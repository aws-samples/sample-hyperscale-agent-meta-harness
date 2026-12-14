//! Issue 1360: a message the user sends while the review round runs reaches the run. Whole runs of the REAL message module in the real
//! driver against the fake engine with the measured behaviour of the pinned engine (`FAKE_ACP_CLINE=1`), the review round on:
//!
//! * The seal consult before the round finds nothing pending and leaves admission open: a `next` message sent during the round's turn is
//!   accepted, goes to the engine as the prompt after the round and is delivered in its turn; the seal consult after it closes admission,
//!   and a send after that seal is refused `run-sealed`.
//! * A run whose review round does not run (the round is off, or skipped for a `BLOCKED:` line) still closes admission at that consult.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::messages::{Message, Mode, RejectReason, State};
use direct_messages_world::*;
use harness_protocol::direct::{REVIEW_RAN, REVIEW_SKIPPED};

const CORRECTION: &str = "Correction from the coordinator: keep the old file name.";
const REVIEW_START: &str = "Review this delivery as the maintainer";

/// The world's configuration with the stage's review round on or off, and the least guard the setting allows (the run has minutes).
fn cfg_review(on: bool) -> Option<direct_support::CfgEdit> {
    Some(Box::new(move |c: &mut agentd::config::Config| {
        if let Some(edit) = cfg() {
            edit(c);
        }
        c.direct.review_round = on;
        c.direct.review_guard = std::time::Duration::from_secs(60);
    }))
}

/// A world on the fake engine: the work turn writes `work.txt` and ends with `say`; every prompt without a script of its own (the review
/// round's, a message's) works for 1.5 s, so a message can be sent while the round's prompt is open.
async fn world(say: &str, review: bool) -> World {
    World::start_scenario_opts(
        direct_support::Opts {
            prompt: directive(&format!(r#"{{"work_ms": 200, "say": "{say}"}}"#)),
            engine_env: env(&[("FAKE_ACP_CLINE_WORK_MS", "1500")]),
            edit_cfg: cfg_review(review),
            timeout_s: 900,
            ..direct_support::Opts::default()
        },
        quick(),
        &pid_dir(),
    )
    .await
}

fn message(id: &str, text: &str, epoch: String) -> Message {
    Message {
        id: id.into(),
        text: text.into(),
        mode: Mode::Next,
        epoch,
        seq: 0,
    }
}

/// The index of the first store call that starts with `prefix`.
fn first_call(calls: &[String], prefix: &str) -> Option<usize> {
    calls.iter().position(|c| c.starts_with(prefix))
}

#[tokio::test(flavor = "multi_thread")]
async fn i1360_a_next_message_sent_during_the_review_round_is_accepted_and_goes_to_the_engine_after_the_round()
 {
    let w = world("DONE: the work is finished.", true).await;
    let run = w.run();
    w.pump();
    let epoch = w.epoch().await;
    // The review round's prompt is open: the seal consult before it has found nothing pending.
    w.until("the review round's prompt", 60, |w| {
        w.d.prompts_received()
            .get(1)
            .is_some_and(|p| p.starts_with(REVIEW_START))
            && w.count("prompt-open") == 2
            && w.count("prompt-end") == 1
    })
    .await;
    let accepted = w.store.accept(message("m1", CORRECTION, epoch.clone()));
    assert_eq!(
        accepted,
        Ok(()),
        "a next message sent during the review round was refused (the seal consult before the round closed admission); store calls: {:?}",
        w.store.calls()
    );
    let _ = run.await.unwrap();
    let p = w.d.prompts_received();
    assert_eq!(
        p.len(),
        3,
        "the task, the review round and the message, in that order: {p:#?}"
    );
    assert!(p[1].starts_with(REVIEW_START), "{p:#?}");
    assert!(
        p[2].contains(CORRECTION),
        "the message is the prompt after the round: {p:#?}"
    );
    assert!(
        matches!(w.store.state("m1"), Some(State::Delivered { .. })),
        "the message is delivered in its turn: {:?}",
        w.store.state("m1")
    );
    let review = w.d.summary().review.expect("the round is recorded");
    assert_eq!(review.status, REVIEW_RAN, "{review:?}");
    // No seal before the round: the first seal comes after the message was claimed, and it is the normal seal of the last consult.
    let calls = w.store.calls();
    let claimed = first_call(&calls, "claim m1").expect("the message was claimed");
    let seal = first_call(&calls, "seal ").expect("the run was sealed");
    assert!(
        claimed < seal,
        "a seal came before the message was claimed: {calls:?}"
    );
    assert_eq!(
        calls[seal],
        format!("seal {epoch} normal"),
        "the last seal consult closes admission: {calls:?}"
    );
    assert!(!w.store.admission_open(), "admission is closed at the end");
    // A send after the last seal is refused as the control plane refuses it: 409 run-sealed, nothing stored.
    assert_eq!(
        w.store.accept(message("m2", "one more thing", epoch)),
        Err(RejectReason::RunSealed)
    );
    assert_eq!(
        w.store.state("m2"),
        None,
        "nothing is stored after the seal"
    );
    w.assert_serial();
}

/// A run whose review round does not run: the first seal is the normal seal of the consult, admission is closed and a send is refused.
async fn assert_sealed_at_the_consult(w: &World, epoch: String) {
    let calls = w.store.calls();
    assert_eq!(
        calls.iter().find(|c| c.starts_with("seal ")),
        Some(&format!("seal {epoch} normal")),
        "the seal consult closed admission: {calls:?}"
    );
    assert!(!w.store.admission_open());
    assert_eq!(
        w.store.accept(message("m1", CORRECTION, epoch)),
        Err(RejectReason::RunSealed)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1360_with_the_review_round_off_the_seal_consult_closes_admission() {
    let w = world("DONE: the work is finished.", false).await;
    let run = w.run();
    w.pump();
    let epoch = w.epoch().await;
    let _ = run.await.unwrap();
    let p = w.d.prompts_received();
    assert_eq!(p.len(), 1, "one prompt and no review round: {p:#?}");
    assert_sealed_at_the_consult(&w, epoch).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i1360_when_the_review_round_is_skipped_the_seal_consult_closes_admission() {
    // The fake engine streams "working" before the final text: the line break puts `BLOCKED:` at the start of a line of its own.
    let w = world(
        "\\nBLOCKED: the build needs an access this session lacks.",
        true,
    )
    .await;
    let run = w.run();
    w.pump();
    let epoch = w.epoch().await;
    let _ = run.await.unwrap();
    let s = w.d.summary();
    let review = s.review.clone().expect("the round is recorded");
    assert_eq!(
        review.status, REVIEW_SKIPPED,
        "{review:?}; last message {:?}; before the round {:?}",
        s.cline_message, s.message_before_review
    );
    let p = w.d.prompts_received();
    assert_eq!(p.len(), 1, "one prompt and no review round: {p:#?}");
    assert_eq!(review.reason.as_deref(), Some("blocked"), "{review:?}");
    assert_sealed_at_the_consult(&w, epoch).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i1360_a_now_message_sent_during_the_review_round_does_not_cut_the_round_and_goes_to_the_engine_after_it()
 {
    let w = world("DONE: the work is finished.", true).await;
    let run = w.run();
    w.pump();
    let epoch = w.epoch().await;
    w.until("the review round's prompt", 60, |w| {
        w.d.prompts_received()
            .get(1)
            .is_some_and(|p| p.starts_with(REVIEW_START))
            && w.count("prompt-open") == 2
            && w.count("prompt-end") == 1
    })
    .await;
    let now = Message {
        mode: Mode::Now,
        ..message("m1", CORRECTION, epoch)
    };
    assert_eq!(
        w.store.accept(now),
        Ok(()),
        "a now message sent during the review round was refused; store calls: {:?}",
        w.store.calls()
    );
    let _ = run.await.unwrap();
    let review = w.d.summary().review.expect("the round is recorded");
    assert_eq!(
        (review.status.as_str(), review.result.as_deref()),
        (REVIEW_RAN, Some("completed")),
        "the message cut the review round: {review:?}"
    );
    let p = w.d.prompts_received();
    assert_eq!(
        p.len(),
        3,
        "the task, the review round and the message: {p:#?}"
    );
    assert!(p[2].contains(CORRECTION), "{p:#?}");
    assert!(
        matches!(w.store.state("m1"), Some(State::Delivered { .. })),
        "{:?}",
        w.store.state("m1")
    );
    assert_eq!(w.count("cancel"), 0, "no cancel was written to the round");
    w.assert_serial();
}

#[tokio::test(flavor = "multi_thread")]
async fn i1360_a_cancel_during_the_review_round_still_closes_admission_at_the_end() {
    let w = world("DONE: the work is finished.", true).await;
    let run = w.run();
    w.pump();
    let epoch = w.epoch().await;
    w.until("the review round's prompt", 60, |w| {
        w.d.prompts_received()
            .get(1)
            .is_some_and(|p| p.starts_with(REVIEW_START))
            && w.count("prompt-open") == 2
            && w.count("prompt-end") == 1
    })
    .await;
    assert_eq!(
        w.store.accept(message("m1", CORRECTION, epoch.clone())),
        Ok(()),
        "admission is open during the round"
    );
    w.canceller.cancel();
    let _ = run.await.unwrap();
    let p = w.d.prompts_received();
    assert_eq!(p.len(), 2, "no prompt after the cancelled round: {p:#?}");
    assert!(
        !w.store.admission_open(),
        "the run ended and admission is still open; store calls: {:?}",
        w.store.calls()
    );
    assert!(
        matches!(w.store.state("m1"), Some(State::Rejected(_))),
        "a message accepted during a cancelled round ends rejected: {:?}",
        w.store.state("m1")
    );
    assert_eq!(
        w.store.accept(message("m2", "one more thing", epoch)),
        Err(RejectReason::RunSealed)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1360_a_message_accepted_during_a_failed_review_round_is_rejected_by_the_close_and_named()
{
    // The review round's prompt works and then the engine dies (the round fails): nothing is sent into the session after a failed round,
    // so the message the user sent during it is rejected by the terminal seal of the close and named in the not-delivered notice.
    let w = World::start_scenario_opts(
        direct_support::Opts {
            prompt: directive(r#"{"work_ms": 200, "say": "DONE: the work is finished."}"#),
            engine_env: env(&[("FAKE_ACP_CLINE_WORK_MS", "1500")]),
            edit_cfg: cfg_review(true),
            review: Some(
                serde_json::to_value(harness_protocol::direct::ReviewOptions::with_text(
                    &format!(
                        "{REVIEW_START}, then stop. {{{{facts}}}} @fake{{\"work_ms\": 4000, \"die_ms\": 2500}}"
                    ),
                    Some(60),
                ))
                .unwrap(),
            ),
            timeout_s: 900,
            ..direct_support::Opts::default()
        },
        quick(),
        &pid_dir(),
    )
    .await;
    let run = w.run();
    w.pump();
    let epoch = w.epoch().await;
    w.until("the review round's prompt", 60, |w| {
        w.d.prompts_received()
            .get(1)
            .is_some_and(|p| p.starts_with(REVIEW_START))
            && w.count("prompt-open") == 2
            && w.count("prompt-end") == 1
    })
    .await;
    assert_eq!(
        w.store.accept(message("m1", CORRECTION, epoch)),
        Ok(()),
        "admission is open during the round"
    );
    let _ = run.await.unwrap();
    let review = w.d.summary().review.expect("the round is recorded");
    assert_eq!(
        review.result.as_deref(),
        Some(harness_protocol::direct::REVIEW_FAILED),
        "TRIGGER ABSENT: the round did not fail: {review:?}"
    );
    assert_eq!(
        w.d.prompts_received().len(),
        2,
        "nothing is sent after a failed round"
    );
    assert_eq!(
        w.store.state("m1"),
        Some(State::Rejected(RejectReason::RunSealed)),
        "{:?}",
        w.store.calls()
    );
    assert!(!w.store.admission_open());
    let notices: Vec<serde_json::Value> =
        w.d.aws
            .progress("notify")
            .into_iter()
            .map(|(_, v)| v)
            .filter(|v| v["reason"] == "message-not-delivered")
            .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["messageId"], "m1");
    assert_eq!(notices[0]["messageReason"], "run-sealed");
}
