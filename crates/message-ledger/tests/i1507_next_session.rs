//! Issue 1507: the start of a later session of a run (`Ledger::next_session`). It retires the worker of the session before, frees what waits
//! for the next worker to take, and opens a seal that session wrote, in one write that also holds the run to be active and not cancelled.
#![allow(clippy::unwrap_used)]

use crate::support;

use harness_protocol::messages::{
    Admission, ClaimResponse, MessageMode, MessageOutcome, MessageState, RejectReason, SealMode,
    SealResponse,
};
use harness_protocol::store::keys;
use message_ledger::mem::MemTable;
use message_ledger::table::{Item, Table, TableError, WriteOp};
use message_ledger::{CloseReason, Ledger, LedgerError, NextSession, Refusal};
use serde_json::{Value, json};
use support::*;

/// The Run item, as control-api and run-session keep it beside the messages.
fn put_run(r: &Rig, status: &str, cancelled: bool) {
    let mut v = json!({"PK": keys::run_pk(RUN), "SK": keys::META, "runId": RUN, "status": status, "version": 3});
    if cancelled {
        v["cancelRequestedAt"] = json!("2026-12-23T10:00:00Z");
    }
    let Value::Object(item) = v else { panic!() };
    r.table.put_raw(item);
}

async fn active() -> Rig {
    let r = rig();
    put_run(&r, "active", false);
    r.ledger
        .report_session(RUN, &gen_(1), "s1", 1)
        .await
        .unwrap();
    r
}

async fn next(r: &Rig) -> NextSession {
    let worker = r.ledger.worker(RUN).await.unwrap();
    r.ledger.next_session(RUN, worker.as_deref()).await.unwrap()
}

fn ready(opened: bool, waiting: &[u32], delivery_unknown: u32) -> NextSession {
    NextSession::Ready {
        opened,
        waiting: waiting.iter().map(|n| mid(*n)).collect(),
        delivery_unknown,
    }
}

async fn admission(r: &Rig) -> Admission {
    r.ledger.list(RUN).await.unwrap().admission
}

async fn seal(r: &Rig, mode: SealMode) {
    let s = r.ledger.seal(RUN, &gen_(1), "s1", mode).await.unwrap();
    assert!(matches!(s, SealResponse::Sealed { .. }), "{s:?}");
}

#[tokio::test]
async fn i1507_what_waited_is_taken_by_the_next_worker_in_the_order_sent_whatever_its_mode() {
    let r = active().await;
    r.admit(1, "first").await;
    let now = send_now(2, "second, meant to interrupt");
    r.ledger.admit(RUN, OWNER, &now).await.unwrap();
    assert_eq!(next(&r).await, ready(false, &[1, 2], 0));
    // Between the two sessions a message is accepted, and nobody is handed one.
    r.admit(3, "third").await;
    assert!(r.ledger.notices(RUN).await.unwrap().is_empty());
    let ack = r
        .ledger
        .report_session(RUN, &gen_(2), "s2", 1)
        .await
        .unwrap();
    assert_eq!((ack.epoch_no, ack.held, ack.delivery_unknown), (2, 0, 0));
    let order: Vec<(String, MessageMode)> = r
        .ledger
        .notices(RUN)
        .await
        .unwrap()
        .into_iter()
        .map(|n| (n.message_id, n.mode))
        .collect();
    let next_mode = MessageMode::Next;
    assert_eq!(
        order,
        [
            (mid(1), next_mode),
            (mid(2), next_mode),
            (mid(3), next_mode)
        ]
    );
}

#[tokio::test]
async fn i1507_a_claimed_message_is_unknown_a_held_one_stays_held_and_neither_is_handed_out() {
    let r = active().await;
    r.admit(1, "held").await;
    r.ledger
        .report_session(RUN, &gen_(1), "s1b", 2)
        .await
        .unwrap();
    r.admit(2, "claimed").await;
    let c = r
        .ledger
        .claim(RUN, &gen_(1), "s1b", None, 1, false)
        .await
        .unwrap();
    assert!(matches!(c, ClaimResponse::Claimed { .. }), "{c:?}");
    assert_eq!(next(&r).await, ready(false, &[], 1));
    r.ledger
        .report_session(RUN, &gen_(2), "s2", 1)
        .await
        .unwrap();
    assert_eq!(r.state(1).await, MessageState::Held);
    assert_eq!(r.state(2).await, MessageState::DeliveryUnknown);
    assert!(r.ledger.notices(RUN).await.unwrap().is_empty());
}

#[tokio::test]
async fn i1507_a_seal_of_the_session_before_is_opened_and_what_it_rejected_stays_rejected() {
    for (mode, why) in [
        (SealMode::Terminal, RejectReason::RunSealed),
        (SealMode::LimitReached, RejectReason::ContinuationLimit),
    ] {
        let r = active().await;
        r.admit(1, "rejected by the seal").await;
        seal(&r, mode).await;
        assert_eq!(
            r.refused(&send(2, "m")).await,
            Refusal::RunSealed(Some(why))
        );
        assert_eq!(next(&r).await, ready(true, &[], 0), "{mode:?}");
        assert_eq!(admission(&r).await, Admission::Open);
        r.admit(3, "to the next session").await;
        assert_eq!(r.state(1).await, MessageState::Rejected);
    }
}

#[tokio::test]
async fn i1507_a_run_that_is_over_or_cancelled_is_never_opened() {
    for (status, flag) in [
        ("complete", false),
        ("blocked", false),
        ("cleared", false),
        ("paused", false),
        ("stalled", false),
        ("active", true),
    ] {
        let r = active().await;
        seal(&r, SealMode::Terminal).await;
        put_run(&r, status, flag);
        assert_eq!(next(&r).await, NextSession::RunOver, "{status} {flag}");
        assert_eq!(admission(&r).await, Admission::Closed, "{status} {flag}");
    }
    // The user's stop, whose close came before its flag was read, is no seal of a session.
    let r = active().await;
    r.ledger.close(RUN, CloseReason::Cancel).await.unwrap();
    assert_eq!(next(&r).await, NextSession::RunOver);
    // No Run item: nothing says that the run is active.
    let r = rig();
    assert_eq!(next(&r).await, NextSession::RunOver);
}

#[tokio::test]
async fn i1507_a_run_that_ends_between_the_read_and_the_write_stays_sealed() {
    let r = active().await;
    seal(&r, SealMode::Terminal).await;
    r.table.before_next_transact(|t| {
        let mut run = t.item(&keys::run_pk(RUN), keys::META).unwrap();
        run.insert("status".into(), json!("cleared"));
        t.put_raw(run);
    });
    assert_eq!(next(&r).await, NextSession::RunOver);
    assert_eq!(admission(&r).await, Admission::Closed);
}

#[tokio::test]
async fn i1507_the_worker_before_can_do_nothing_after_the_next_session_started() {
    let r = active().await;
    r.admit(1, "m").await;
    next(&r).await;
    let g = gen_(1);
    let late = r.ledger.seal(RUN, &g, "s1", SealMode::Terminal).await;
    assert_eq!(refusal(late.unwrap_err()), Refusal::StaleGeneration);
    let late = r.ledger.claim(RUN, &g, "s1", None, 1, false).await;
    assert_eq!(refusal(late.unwrap_err()), Refusal::StaleGeneration);
    let late = r.ledger.report_session(RUN, &g, "s1c", 9).await;
    assert_eq!(refusal(late.unwrap_err()), Refusal::StaleGeneration);
    assert_eq!(admission(&r).await, Admission::Open);
    assert_eq!(r.state(1).await, MessageState::Pending);
}

/// A start that is tried again writes nothing the second time, and an attempt that was overtaken leaves the live worker alone.
#[tokio::test]
async fn i1507_a_repeat_changes_nothing_and_a_newer_worker_is_never_retired() {
    let r = active().await;
    r.admit(1, "m").await;
    assert_eq!(next(&r).await, ready(false, &[1], 0));
    let wrote = r.table.stats().committed;
    assert_eq!(next(&r).await, ready(false, &[1], 0));
    assert_eq!(r.table.stats().committed, wrote);
    r.ledger
        .report_session(RUN, &gen_(2), "s2", 1)
        .await
        .unwrap();
    for seen in [Some(gen_(1)), None] {
        let late = r.ledger.next_session(RUN, seen.as_deref()).await.unwrap();
        assert_eq!(late, NextSession::NewerWorker, "{seen:?}");
    }
    assert_eq!(r.ledger.worker(RUN).await.unwrap(), Some(gen_(2)));
    assert_eq!(r.ledger.notices(RUN).await.unwrap().len(), 1);
}

/// A control item whose list lost track of a message must not keep a run from its next session: the start settles from the message items,
/// as the close at the end does.
#[tokio::test]
async fn i1507_a_list_that_lost_track_of_a_message_does_not_stop_the_next_session() {
    let r = active().await;
    r.admit(1, "m").await;
    let mut ctl = r.table.item(&keys::run_pk(RUN), keys::MESSAGE_CTL).unwrap();
    ctl["open"][0]["state"] = json!("dispatching");
    r.table.put_raw(ctl);
    assert_eq!(next(&r).await, ready(false, &[1], 0));
    r.ledger
        .report_session(RUN, &gen_(2), "s2", 1)
        .await
        .unwrap();
    assert_eq!(r.ledger.notices(RUN).await.unwrap().len(), 1);
}

/// A message sent as `now` keeps that wish over a hand-over: its record says so while it waits, and the claim of the next worker answers
/// `now`, for one that waited before the end, one sent in the gap and one a worker claimed and gave back. The record of the delivered
/// message carries no such sentence, which would read as a message that was never read.
#[tokio::test]
async fn i1507_a_message_sent_as_now_keeps_its_wish_until_the_next_worker_claims_it() {
    let mut wrong = Vec::new();
    for when in ["before", "gap", "given back"] {
        let r = active().await;
        let now = send_now(1, "wrong branch, stop");
        if when != "gap" {
            r.ledger.admit(RUN, OWNER, &now).await.unwrap();
        }
        if when == "given back" {
            let c = r.ledger.claim(RUN, &gen_(1), "s1", None, 1, false).await;
            assert!(matches!(c, Ok(ClaimResponse::Claimed { .. })));
            let back = MessageOutcome::Released;
            r.ledger
                .outcome(RUN, &gen_(1), "s1", &mid(1), 1, &back)
                .await
                .unwrap();
        }
        next(&r).await;
        if when == "gap" {
            r.ledger.admit(RUN, OWNER, &now).await.unwrap();
        }
        let v = r.view(1).await;
        assert_eq!(
            (v.mode, v.state),
            (MessageMode::Next, MessageState::Pending)
        );
        let says = v
            .detail
            .as_deref()
            .is_some_and(|d| d.starts_with("sent to interrupt"));
        r.ledger
            .report_session(RUN, &gen_(2), "s2", 1)
            .await
            .unwrap();
        let c = r.ledger.claim(RUN, &gen_(2), "s2", None, 3, false).await;
        let Ok(ClaimResponse::Claimed { messages, .. }) = c else {
            panic!("{c:?}")
        };
        if !says || messages[0].mode != MessageMode::Now {
            wrong.push((when, v.detail, messages[0].mode));
            continue;
        }
        let sent = MessageOutcome::Submitted { turn: 1 };
        let attempt = messages[0].attempt;
        r.ledger
            .outcome(RUN, &gen_(2), "s2", &mid(1), attempt, &sent)
            .await
            .unwrap();
        assert_eq!(r.view(1).await.detail, None);
        let told = r.ledger.delivered(RUN).await.unwrap();
        assert_eq!((told.messages.len(), told.unconfirmed.len()), (1, 0));
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// More messages wait than one claim takes: those sent as `now` are among the ones it takes, and one it leaves is handed out as `now`, so
/// the worker interrupts for it.
#[tokio::test]
async fn i1507_the_first_claim_of_a_session_takes_what_was_sent_as_now_first() {
    let r = active().await;
    for n in 1..=3 {
        r.admit(n, "next").await;
    }
    for n in 4..=7 {
        r.ledger
            .admit(RUN, OWNER, &send_now(n, "now"))
            .await
            .unwrap();
    }
    next(&r).await;
    r.ledger
        .report_session(RUN, &gen_(2), "s2", 1)
        .await
        .unwrap();
    let c = r.ledger.claim(RUN, &gen_(2), "s2", None, 3, false).await;
    let Ok(ClaimResponse::Claimed { messages, .. }) = c else {
        panic!("{c:?}")
    };
    let ids: Vec<&str> = messages.iter().map(|m| m.message_id.as_str()).collect();
    assert_eq!(ids, [mid(4), mid(5), mid(6)]);
    let left = r.ledger.notices(RUN).await.unwrap();
    let left: Vec<_> = left.into_iter().map(|n| (n.message_id, n.mode)).collect();
    let next_mode = MessageMode::Next;
    assert_eq!(
        left,
        [
            (mid(7), MessageMode::Now),
            (mid(1), next_mode),
            (mid(2), next_mode),
            (mid(3), next_mode)
        ]
    );
}

/// Session 1 was lost before its worker reported itself, so the run has had no session: the messages that waited keep their wish all the same,
/// also the one the first claim leaves.
#[tokio::test]
async fn i1507_the_wish_holds_when_the_session_before_never_reported_itself() {
    let r = rig();
    put_run(&r, "active", false);
    r.admit(1, "next").await;
    for n in 2..=5 {
        r.ledger
            .admit(RUN, OWNER, &send_now(n, "now"))
            .await
            .unwrap();
    }
    next(&r).await;
    r.ledger
        .report_session(RUN, &gen_(2), "s2", 1)
        .await
        .unwrap();
    let c = r.ledger.claim(RUN, &gen_(2), "s2", None, 3, false).await;
    let Ok(ClaimResponse::Claimed { messages, .. }) = c else {
        panic!("{c:?}")
    };
    let ids: Vec<&str> = messages.iter().map(|m| m.message_id.as_str()).collect();
    assert_eq!(ids, [mid(2), mid(3), mid(4)]);
    let left = r.ledger.notices(RUN).await.unwrap();
    assert_eq!(
        (left[0].message_id.clone(), left[0].mode),
        (mid(5), MessageMode::Now)
    );
}

/// Issue 1541: the list still names a message whose item says withdrawn. One sent as `now` behind it goes out at once, whatever the claim could
/// take; the claim that reaches the wrong entry says that the two disagree.
#[tokio::test]
async fn i1541_a_now_message_behind_one_the_list_is_wrong_about_goes_out_at_once() {
    for limit in [1, 3] {
        let r = active().await;
        r.admit(1, "next").await;
        let now = send_now(2, "now");
        r.ledger.admit(RUN, OWNER, &now).await.unwrap();
        next(&r).await;
        r.session(2, "s2").await;
        let sk = keys::message_sk(&mid(1));
        let mut item = r.table.item(&keys::run_pk(RUN), &sk).unwrap();
        item.insert("state".into(), json!("withdrawn"));
        r.table.put_raw(item);
        assert_eq!(ids(&claimed(r.claim(2, "s2", limit).await)), [mid(2)]);
        let sent = MessageOutcome::Submitted { turn: 1 };
        r.outcome(2, "s2", 2, 1, &sent).await.unwrap();
        let e = r.claim_err(2, "s2", limit).await;
        assert!(matches!(e, LedgerError::Unavailable(_)), "{e:?}");
    }
}

/// The table of a run in which the item with this sort key cannot be read now.
struct Throttled(MemTable, String);

impl Table for Throttled {
    async fn get(&self, pk: &str, sk: &str) -> Result<Option<Item>, TableError> {
        if sk == self.1 {
            return Err(TableError::Unavailable("throttled".into()));
        }
        self.0.get(pk, sk).await
    }
    async fn query(&self, pk: &str, sk_prefix: &str) -> Result<Vec<Item>, TableError> {
        self.0.query(pk, sk_prefix).await
    }
    async fn transact(&self, ops: Vec<WriteOp>) -> Result<(), TableError> {
        self.0.transact(ops).await
    }
}

/// Pins what stays (issue 1541): a store that does not answer says nothing about the message, so a later `now` message does not overtake it.
#[tokio::test]
async fn i1541_a_message_the_store_could_not_read_is_not_overtaken() {
    let r = active().await;
    for n in 1..=2 {
        let now = send_now(n, "now");
        r.ledger.admit(RUN, OWNER, &now).await.unwrap();
    }
    let table = Throttled(r.table.clone(), keys::message_sk(&mid(1)));
    let ledger = Ledger::with_clock(table, r.clock.clone());
    let c = ledger.claim(RUN, &gen_(1), "s1", None, 1, false).await;
    assert!(matches!(c, Err(LedgerError::Unavailable(_))), "{c:?}");
    assert_eq!(ids(&claimed(r.claim(1, "s1", 1).await)), [mid(1)]);
}

/// Issue 1541: a message sent as `now` waited between two sessions as a `next` one, and another `now` came after it. When the store cannot read
/// the first at this moment, the later one does not go out before it: the claim is asked again.
#[tokio::test]
async fn i1541_a_later_now_message_waits_for_a_wish_the_store_could_not_read() {
    let r = active().await;
    let now = send_now(1, "now");
    r.ledger.admit(RUN, OWNER, &now).await.unwrap();
    next(&r).await;
    r.session(2, "s2").await;
    let now = send_now(2, "now");
    r.ledger.admit(RUN, OWNER, &now).await.unwrap();
    let table = Throttled(r.table.clone(), keys::message_sk(&mid(1)));
    let ledger = Ledger::with_clock(table, r.clock.clone());
    let c = ledger.claim(RUN, &gen_(2), "s2", None, 1, false).await;
    assert!(matches!(c, Err(LedgerError::Unavailable(_))), "{c:?}");
    assert_eq!(ids(&claimed(r.claim(2, "s2", 1).await)), [mid(1)]);
}
