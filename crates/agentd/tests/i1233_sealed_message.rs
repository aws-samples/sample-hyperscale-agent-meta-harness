//! Issue 1233: a run that ends while a `--next` message of the user waits unclaimed (here the deadline ends a long first prompt) names the
//! message: the terminal seal rejects it with `run-sealed` on the control plane, and agentd writes the user notice (`turn.progress`, kind
//! `notify`, reason `message-not-delivered`, with the id, the state and the reason) and the summary's observation `message_not_delivered`.
//! A message the run delivered, or a run that ended with nothing waiting, has neither. The worker knows the state and the reason from the
//! answer of its own terminal seal: the seal rejects every pending message with `run-sealed` and counts them (`SealResponse::Sealed`
//! `rejected`), and agentd names the messages only when that count is the number of unclaimed messages it holds.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::messages::{MemoryStore, Mode, RejectReason, State};
use direct_messages_world::*;
use direct_support::{Direct, Opts};
use harness_protocol::direct::{DirectObservationKind, DirectOutcome};
use harness_protocol::messages::MessageState;
use std::time::Duration;

const MID: &str = "01M9AWGV9P6RPC7Y1PF66S6JJQ";

async fn world(prompt: &str, timeout_s: u32) -> World {
    let d = Direct::start(Opts {
        prompt: prompt.to_string(),
        engine_env: env(&[]),
        edit_cfg: cfg(),
        timeout_s,
        ..Opts::default()
    })
    .await;
    World::around(d, MemoryStore::new(), quick(), &pid_dir())
}

#[tokio::test(flavor = "multi_thread")]
async fn i1233_a_run_that_ends_with_an_unclaimed_message_names_it_rejected_run_sealed() {
    // The first prompt works longer than the run may run: the deadline ends it, and no turn end follows to claim the message.
    let w = world(&directive(r#"{"work_ms": 60000}"#), 8).await;
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    w.send(MID, "Coordinator note: RV-INT2-03", Mode::Next)
        .await;
    // TRIGGER PRESENT: the message reached the module's queue while the prompt was open.
    w.until("the message in the module's queue", 5, |w| {
        w.hook.queued().iter().any(|q| q == MID)
    })
    .await;
    run.await.unwrap();
    assert_eq!(
        w.store.state(MID),
        Some(State::Rejected(RejectReason::RunSealed)),
        "{:?}",
        w.store.calls()
    );
    let s = w.d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedTimeout, "{}", s.label);
    let o = s
        .observations
        .iter()
        .find(|o| o.kind == DirectObservationKind::MessageNotDelivered)
        .unwrap_or_else(|| panic!("no observation names the message: {:?}", s.observations));
    assert_eq!(o.message_id.as_deref(), Some(MID));
    assert_eq!(
        o.message_state.as_deref(),
        Some(MessageState::Rejected.word())
    );
    assert_eq!(
        o.message_reason.as_deref(),
        Some(harness_protocol::messages::RejectReason::RunSealed.word())
    );
    let notices: Vec<serde_json::Value> =
        w.d.aws
            .progress("notify")
            .into_iter()
            .map(|(_, v)| v)
            .filter(|v| v["reason"] == "message-not-delivered")
            .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["messageId"], MID);
    assert_eq!(notices[0]["state"], "rejected");
    assert_eq!(notices[0]["messageReason"], "run-sealed");
    assert_eq!(
        notices[0]["detail"],
        "not delivered: the run ended before this message went out (rejected, run-sealed)"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delivered_message_is_named_in_no_observation_and_no_notice() {
    let w = world(&directive(r#"{"work_ms": 1200}"#), 120).await;
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    w.send(MID, r#"also this @fake{"say": "DONE"}"#, Mode::Next)
        .await;
    run.await.unwrap();
    assert_eq!(w.store.state(MID), Some(State::Delivered { turn: 2 }));
    let s = w.d.summary();
    assert!(
        s.observations
            .iter()
            .all(|o| o.kind != DirectObservationKind::MessageNotDelivered),
        "{:?}",
        s.observations
    );
    assert!(
        w.d.aws
            .progress("notify")
            .iter()
            .all(|(_, v)| v["reason"] != "message-not-delivered")
    );
    tokio::time::sleep(Duration::from_millis(1)).await;
}
