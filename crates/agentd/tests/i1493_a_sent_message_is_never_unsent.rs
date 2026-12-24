//! Issue 1493: a message that was sent never ends as not sent and never waits again. The second question of the first prompt's job and a
//! turn end claim the same message; the question is answered first, so a copy of the message waits in `ready` while the turn end sends it.
//! The copy must leave `ready` when the message goes out: the close names every message in `ready` not sent, and a change of the session
//! gives its claim back, so the user could confirm it and the engine would read it twice.
//!
//! Whole runs with the rig of `i1493fix_late_hand_out.rs`: the store's doors set the order of the two answers.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;
use crate::i1493fix_late_hand_out::{
    Rig, calls_of, capture_before_the_question, count, message, task, until,
};

use agentd::direct::messages::{Mode, Op, Settings, State};
use direct_messages_world::*;
use harness_protocol::direct::DirectOutcome;
use harness_protocol::runtime::InvocationResponse;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::task::JoinHandle;

const TAKEN_OVER: &str = "message m1 was claimed and its answer lost; it is taken over";
const ACK_OWED: &str = "acknowledging message m1 not posted yet";
/// The user's words; their prompt works until the run is cancelled.
const LONG_WORK: &str = r#"Also keep the red record @fake{"work_ms": 30000}"#;

fn logged(r: &Rig, what: &str) -> bool {
    r.lines().iter().any(|l| l.contains(what))
}

/// A run in which two claims return the message `m1` that `arrange` stores, and the copy of the one is in `ready` before the other is
/// answered: the question before the first prompt never reaches the store, the job of the first prompt asks again and takes `m1`, and the
/// turn end claims it by its id meanwhile. The question is answered first. Returns while the turn end's answer waits at its door.
async fn claimed_twice(
    settings: Settings,
    arrange: impl Fn(&Rig),
) -> (Rig, JoinHandle<InvocationResponse>) {
    let r = Rig::start(
        &task(1_000),
        Settings {
            // The two claims stand at their doors for longer than the first turn lasts.
            store_timeout: Duration::from_secs(20),
            ..settings
        },
    )
    .await;
    arrange(&r);
    r.store.fail(Op::Claim, 1);
    r.doors.hold_answers();
    r.doors.hold_held_from(2);
    r.doors.hold_claim("m1", false);
    let kept = Arc::new(Mutex::new(Vec::new()));
    let before = Arc::new(capture_before_the_question(&r.store, kept.clone()));
    let run = r.run(vec![before], Vec::new());
    until(
        "the answer of the job's question to be out",
        30,
        || count(&r.engine_log(), "prompt-open") >= 1 && r.doors.held.arrived(),
        || r.why(),
    )
    .await;
    r.hook.offer(kept.lock().unwrap().clone());
    until(
        "the answer of the turn end's claim to be out",
        30,
        || r.doors.claim.arrived(),
        || r.why(),
    )
    .await;
    r.doors.held.open();
    until(
        "the job to take the message over",
        30,
        || logged(&r, TAKEN_OVER),
        || r.why(),
    )
    .await;
    (r, run)
}

/// [`claimed_twice`], and the turn end sends `text`. `ack` arranges the acknowledgement before the run starts. Returns once the prompt of
/// `m1` is open.
async fn sent_with_a_copy_in_ready(
    text: &str,
    ack: impl Fn(&Rig),
) -> (Rig, JoinHandle<InvocationResponse>) {
    let (r, run) = claimed_twice(quick(), |r| {
        r.store.accept(message("m1", text, Mode::Next, "")).unwrap();
        ack(r);
    })
    .await;
    r.doors.claim.open();
    until(
        "the prompt of the message to be open",
        30,
        || count(&r.engine_log(), "prompt-open") >= 2,
        || r.why(),
    )
    .await;
    assert_eq!(
        r.d.prompts_received(),
        [task(1_000), text.to_string()],
        "TRIGGER PRESENT: the message went out: {}",
        r.why()
    );
    (r, run)
}

/// The acknowledgement fails every try, and the user cancels the run in the turn of the message: the close posts the owed
/// acknowledgement, and never that the message was not sent.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_the_close_never_calls_a_message_that_went_out_not_sent() {
    let (r, run) =
        sent_with_a_copy_in_ready(LONG_WORK, |r| r.store.fail(Op::Submitted, quick().retries))
            .await;
    until(
        "the acknowledgement to fail every try",
        30,
        || logged(&r, ACK_OWED),
        || r.why(),
    )
    .await;
    r.canceller.cancel();
    run.await.unwrap();
    assert_eq!(r.d.summary().outcome, DirectOutcome::StoppedByUser);
    assert_eq!(
        calls_of(&r.store, "failed m1 "),
        0,
        "a message that went out is not named not sent: {}",
        r.why()
    );
    assert_eq!(
        r.store.state("m1"),
        Some(State::Delivered { turn: 2 }),
        "{}",
        r.why()
    );
}

/// The same run with an acknowledgement that is still in flight when the close has waited for it.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_the_close_never_calls_a_message_not_sent_while_its_acknowledgement_is_in_flight() {
    let (r, run) = sent_with_a_copy_in_ready(LONG_WORK, |r| r.doors.hold_submitted("m1")).await;
    until(
        "the acknowledgement to be in flight",
        30,
        || r.doors.submitted.arrived(),
        || r.why(),
    )
    .await;
    r.canceller.cancel();
    run.await.unwrap();
    assert_eq!(r.d.summary().outcome, DirectOutcome::StoppedByUser);
    assert_eq!(
        calls_of(&r.store, "failed m1 "),
        0,
        "a message that went out is not named not sent: {}",
        r.why()
    );
    r.doors.submitted.open();
}

/// The engine dies in the turn of the message and a fresh session starts: the claim of a message that went out is not given back, so it
/// is not held for the user to confirm and cannot be sent twice.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_session_change_never_gives_back_a_message_that_went_out() {
    let dying = r#"Also keep the red record @fake{"gen": 1, "work_ms": 8000, "die_ms": 1500}"#;
    let (r, run) =
        sent_with_a_copy_in_ready(dying, |r| r.store.fail(Op::Submitted, quick().retries)).await;
    let resp = run.await.unwrap();
    assert!(
        logged(&r, ACK_OWED),
        "TRIGGER PRESENT: the acknowledgement was owed when the session changed: {}",
        r.why()
    );
    let received = r.d.prompts_received();
    assert!(
        received.len() >= 3,
        "TRIGGER PRESENT: a fresh session started: {resp:?}\n{}",
        r.why()
    );
    assert_eq!(
        calls_of(&r.store, "release m1"),
        0,
        "the claim of a message that went out is not given back: {}",
        r.why()
    );
    assert_eq!(
        r.store.history("m1"),
        [
            State::Accepted,
            State::Pending,
            State::Dispatching,
            State::Delivered { turn: 2 }
        ],
        "{}",
        r.why()
    );
    assert_eq!(
        received.iter().filter(|p| p.as_str() == dying).count(),
        1,
        "it goes out once: {received:?}"
    );
}

/// A passed check result sends no prompt; it is taken. The user cancels while the turn end takes it, the control plane does not answer,
/// and the turn end has no time for another message: the close reports the result taken, and never not sent.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_the_close_never_calls_a_check_result_that_was_taken_not_sent() {
    let settings = Settings {
        decision_cap: Duration::from_millis(400),
        ..quick()
    };
    let (r, run) = claimed_twice(settings, |r| {
        let check = serde_json::from_value(serde_json::json!({
            "roundId": "R-17", "headSha": "a".repeat(40), "outcome": "passed"
        }))
        .unwrap();
        r.store
            .accept_with_check(message("m1", "the check passed", Mode::Next, ""), check)
            .unwrap();
        r.store.fail(Op::CheckTaken, quick().retries);
        r.store.delay(Op::CheckTaken, Duration::from_millis(200));
    })
    .await;
    r.canceller.cancel();
    r.doors.claim.open();
    run.await.unwrap();
    assert!(
        logged(&r, "taking message m1 as a check result not posted yet")
            && logged(&r, "the decision took too long"),
        "TRIGGER PRESENT: the taking is owed and the turn end stopped after it: {}",
        r.why()
    );
    assert_eq!(
        calls_of(&r.store, "failed m1 "),
        0,
        "a result that was taken is not named not sent: {}",
        r.why()
    );
    assert_eq!(
        r.store.state("m1"),
        Some(State::Delivered { turn: 0 }),
        "{}",
        r.why()
    );
}
