//! Issue 1525: one place of the ledger decides what becomes of a message. This table walks every state a message can be in and everything a
//! writer can see of it: the owner's calls, the worker's outcomes, a new session, a new worker, the start of a later session, the seals, the
//! finalize and the cancel, also for a stored item that cannot be read. A cell is the state the owner reads afterwards; `!` says that the
//! writer was refused. From every cell the run's end leaves one end that nothing changes any more, and no claim hands the message out twice.
#![allow(clippy::unwrap_used)]

use crate::support;

use harness_protocol::messages::{
    ClaimResponse, MessageOutcome, MessageState, RejectReason, SealMode,
};
use harness_protocol::store::keys;
use message_ledger::{CloseReason, LedgerError};
use serde_json::json;
use support::*;

/// The states message 1 is brought to; `x-` is the same with a stored item that cannot be read.
const STATES: [&str; 13] = [
    "pending",
    "held",
    "dispatching",
    "delivered",
    "not-read",
    "withdrawn",
    "rejected",
    "superseded",
    "failed",
    "unknown",
    "x-pending",
    "x-dispatching",
    "x-delivered",
];

/// One column for each of [`STATES`]. A word is the state (or the reason of a rejection) that `event` brought; `=` is what it was before.
const TABLE: &str = "
withdraw:      withdrawn withdrawn =! =! =! = =! =! =! =! =! =! =!
confirm:       =! superseded =! =! =! =! =! =! =! superseded =! =! =!
claim:         dispatching =! = =! =! =! =! =! =! =! =! =! =!
submitted:     =! =! delivered = = =! =! =! =! =! =! delivered =
failed:        =! =! failed =! =! =! =! =! = =! =! failed =!
released:      =! =! pending =! =! =! =! =! =! =! =! failed =!
refused:       continuation-limit =! continuation-limit =! =! =! = =! =! =! =! continuation-limit =!
not-read:      =! =! =! = = =! =! =! =! =! =! =! =
check-taken:   =! =! =! =! =! =! =! =! =! =! =! =! =!
fetch-staged:  =! =! =! =! =! =! =! =! =! =! =! = =
new-session:   held = = = = = = = = = = = =
new-worker:    held = delivery-unknown = = = = = = = = delivery-unknown =
next-session:  = = delivery-unknown = = = = = = = = delivery-unknown =
seal:          = run-sealed =! = = = = = = = = =! =
seal-limit:    continuation-limit continuation-limit =! = = = = = = = = =! =
seal-terminal: run-sealed run-sealed delivery-unknown = = = = = = = = delivery-unknown =
finalize:      run-sealed run-sealed delivery-unknown = = = = = = = = delivery-unknown =
cancel:        run-cancelled run-cancelled = = = = = = = = = delivery-unknown =
";

/// The worker that holds the run: its number, its session and the attempt of its claim of message 1.
struct At {
    r: Rig,
    worker: u32,
    epoch: &'static str,
    attempt: u32,
}

impl At {
    async fn post(&self, o: MessageOutcome) -> bool {
        ok(self
            .r
            .outcome(self.worker, self.epoch, 1, self.attempt, &o)
            .await)
    }

    /// The state and the reason of message 1 in the list the owner reads.
    async fn told(&self) -> (MessageState, Option<RejectReason>) {
        let page = self.r.ledger.list(RUN).await.unwrap();
        let of = page.messages.iter().filter(|m| m.message_id == mid(1));
        let of: Vec<_> = of.map(|m| (m.state, m.reason)).collect();
        assert_eq!(of.len(), 1, "the owner reads the message once");
        of[0]
    }
}

fn ok<T: std::fmt::Debug>(r: Result<T, LedgerError>) -> bool {
    if let Err(LedgerError::Unavailable(why)) = &r {
        assert!(why.contains("cannot be read"), "{why}");
    }
    r.is_ok()
}

async fn at(state: &str) -> At {
    let r = rig();
    let run = json!({"PK": keys::run_pk(RUN), "SK": keys::META, "runId": RUN, "status": "active", "version": 1});
    r.table.put_raw(run.as_object().unwrap().clone());
    r.session(1, "s1").await;
    r.admit(1, "m").await;
    let (name, bad) = match state.strip_prefix("x-") {
        Some(name) => (name, true),
        None => (state, false),
    };
    let mut a = At {
        r,
        worker: 1,
        epoch: "s1",
        attempt: 0,
    };
    if !matches!(name, "pending" | "held" | "withdrawn" | "superseded") {
        claimed(a.r.claim(1, "s1", 1).await);
        a.attempt = 1;
    }
    let done = match name {
        "pending" | "dispatching" => true,
        "held" | "superseded" => {
            a.r.session(1, "s2").await;
            a.epoch = "s2";
            name == "held" || {
                let copy = confirm(2, "m", 1, "s2");
                ok(a.r.ledger.admit(RUN, OWNER, &copy).await)
            }
        }
        "delivered" => a.post(MessageOutcome::Submitted { turn: 2 }).await,
        "not-read" => {
            a.post(MessageOutcome::Submitted { turn: 2 }).await && a.post(not_read()).await
        }
        "withdrawn" => ok(a.r.ledger.withdraw(RUN, &mid(1)).await),
        "rejected" => a.post(refused()).await,
        "failed" => a.post(failed()).await,
        "unknown" => {
            a.r.session(2, "s2").await;
            (a.worker, a.epoch) = (2, "s2");
            true
        }
        other => panic!("{other}"),
    };
    assert!(done, "{state}");
    if bad {
        let sk = keys::message_sk(&mid(1));
        let mut i = a.r.table.item(&keys::run_pk(RUN), &sk).unwrap();
        i.insert("seq".into(), json!("one"));
        a.r.table.put_raw(i);
    }
    a
}

fn not_read() -> MessageOutcome {
    MessageOutcome::NotRead {
        detail: "not read; the run ended".into(),
    }
}

fn failed() -> MessageOutcome {
    MessageOutcome::Failed {
        detail: "not-sent".into(),
    }
}

fn refused() -> MessageOutcome {
    MessageOutcome::Rejected {
        reason: RejectReason::ContinuationLimit,
    }
}

const EVENTS: [&str; 18] = [
    "withdraw",
    "confirm",
    "claim",
    "submitted",
    "failed",
    "released",
    "refused",
    "not-read",
    "check-taken",
    "fetch-staged",
    "new-session",
    "new-worker",
    "next-session",
    "seal",
    "seal-limit",
    "seal-terminal",
    "finalize",
    "cancel",
];

/// Shows `event` to message 1; whether the writer was answered and not refused.
async fn see(a: &At, event: &str) -> bool {
    let (l, g) = (&a.r.ledger, gen_(a.worker));
    let seal = |mode| l.seal(RUN, &g, a.epoch, mode);
    match event {
        "withdraw" => ok(l.withdraw(RUN, &mid(1)).await),
        "confirm" => ok(l.admit(RUN, OWNER, &confirm(3, "m", 1, a.epoch)).await),
        "claim" => {
            let c = l.claim(RUN, &g, a.epoch, Some(&mid(1)), 1, false).await;
            matches!(c, Ok(ClaimResponse::Claimed { .. }))
        }
        "submitted" => a.post(MessageOutcome::Submitted { turn: 2 }).await,
        "failed" => a.post(failed()).await,
        "released" => a.post(MessageOutcome::Released).await,
        "refused" => a.post(refused()).await,
        "not-read" => a.post(not_read()).await,
        "check-taken" => a.post(MessageOutcome::CheckTaken).await,
        "fetch-staged" => {
            let state = harness_protocol::messages::FetchStageState::Ready;
            a.post(MessageOutcome::FetchStaged {
                state,
                detail: None,
            })
            .await
        }
        "new-session" => ok(l.report_session(RUN, &g, "s8", 8).await),
        "new-worker" => ok(l.report_session(RUN, &gen_(8), "s8", 1).await),
        "next-session" => ok(l.next_session(RUN, Some(&g)).await),
        "seal" => ok(seal(SealMode::Normal).await),
        "seal-limit" => ok(seal(SealMode::LimitReached).await),
        "seal-terminal" => ok(seal(SealMode::Terminal).await),
        "finalize" => ok(l.close(RUN, CloseReason::Finalize).await),
        "cancel" => ok(l.close(RUN, CloseReason::Cancel).await),
        other => panic!("{other}"),
    }
}

#[tokio::test]
async fn i1525_every_state_meets_every_event_and_ends_once() {
    let mut table: Vec<String> = Vec::new();
    let mut wrong: Vec<String> = Vec::new();
    for event in EVENTS {
        let mut row = format!("{event}:");
        for state in STATES {
            let a = at(state).await;
            let before = a.told().await;
            let case = format!("{state} x {event}");
            let answered = see(&a, event).await;
            let (now, reason) = a.told().await;
            row.push(' ');
            row.push_str(match reason {
                Some(why) if (now, reason) != before => why.word(),
                _ if (now, reason) != before => now.word(),
                _ => "=",
            });
            row.push_str(if answered { "" } else { "!" });
            // The same again changes nothing: an answer that was lost is asked for once more.
            see(&a, event).await;
            let again = a.told().await;
            if again != (now, reason) {
                wrong.push(format!("{case}, again: {now:?} became {again:?}"));
            }
            // A message that was taken and not given back goes to no engine a second time.
            if !matches!(state, "pending" | "held" | "x-pending") && event != "released" {
                for (g, epoch) in [(a.worker, a.epoch), (8, "s8")] {
                    let c = a.r.ledger.claim(RUN, &gen_(g), epoch, None, 3, false).await;
                    if let Ok(ClaimResponse::Claimed {
                        messages,
                        redelivered: false,
                    }) = c
                        && ids(&messages).contains(&mid(1))
                    {
                        wrong.push(format!("{case}: handed out again"));
                    }
                }
            }
            // An end stands: the run's end and whatever a writer sees later change nothing of it. What the run's end finds open gets one.
            let mut end = a.told().await;
            for later in ["finalize"].iter().chain(&EVENTS) {
                // What stays allowed: a delivered message is named not read, and one that may have been delivered is sent again as a copy.
                if matches!(*later, "next-session" | "not-read" | "confirm") {
                    continue;
                }
                see(&a, later).await;
                let then = a.told().await;
                if end.0.is_settled() && then != end {
                    wrong.push(format!("{case}, then {later}: {end:?} became {then:?}"));
                }
                end = then;
                if !end.0.is_settled() || (end.0 == MessageState::Rejected && end.1.is_none()) {
                    wrong.push(format!("{case}, then {later}: no end: {end:?}"));
                }
            }
        }
        table.push(row);
    }
    assert!(wrong.is_empty(), "{} faults: {wrong:#?}", wrong.len());
    let want: Vec<String> = TABLE
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect();
    assert_eq!(table, want);
}

/// What stays: the list says that this worker holds a message and the message names another one. Something else wrote it, so the claim hands out
/// nothing and says so.
#[tokio::test]
async fn i1525_a_claim_that_the_message_gives_to_another_worker_hands_out_nothing() {
    let a = at("dispatching").await;
    a.r.admit(2, "m").await;
    let sk = keys::message_sk(&mid(1));
    let mut i = a.r.table.item(&keys::run_pk(RUN), &sk).unwrap();
    i.insert("claimedBy".into(), json!(gen_(9)));
    a.r.table.put_raw(i);
    let e = a.r.claim_err(1, "s1", 1).await;
    assert!(matches!(e, LedgerError::Unavailable(_)), "{e:?}");
    assert_eq!(a.r.state(2).await, MessageState::Pending);
}

/// A waiting message that is not what the list says does not stop a claim that takes only the one before it. A claim that reaches it says that the
/// two disagree.
#[tokio::test]
async fn i1525_a_claim_hands_out_what_it_can_beside_a_message_the_list_is_wrong_about() {
    let r = rig();
    r.session(1, "s1").await;
    r.admit(1, "m").await;
    r.admit(2, "m").await;
    let sk = keys::message_sk(&mid(2));
    let mut i = r.table.item(&keys::run_pk(RUN), &sk).unwrap();
    i.insert("state".into(), json!("withdrawn"));
    r.table.put_raw(i);
    assert_eq!(ids(&claimed(r.claim(1, "s1", 1).await)), [mid(1)]);
    let sent = MessageOutcome::Submitted { turn: 2 };
    r.outcome(1, "s1", 1, 1, &sent).await.unwrap();
    let e = r.claim_err(1, "s1", 1).await;
    assert!(matches!(e, LedgerError::Unavailable(_)), "{e:?}");
}
