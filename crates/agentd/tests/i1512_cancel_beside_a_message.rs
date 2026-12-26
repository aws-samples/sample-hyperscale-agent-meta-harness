//! Issue 1512, whole runs with the rig of `i1493_now_message_meets_a_provider_failure.rs`: the user's cancel beside a `now` message whose
//! own `session/cancel` is written already, an error that came before the user's cancel, and a message's cancel that the engine
//! acknowledges while the provider still fails. A probe raises the user's cancel when the client has read the error, so the order of the
//! two is set by the wire and never by a pause.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
use crate::i1493_now_message_meets_a_provider_failure::{DOWN, REFUSED, Setup, cut, failing};
use crate::i1493fix_late_hand_out::{FIRST, OPUS_GLOBAL, Probe, Rig, count, spec, until};

use agentd::acp::Dir;
use direct_messages_world::*;
use harness_protocol::direct::DirectOutcome;
use harness_protocol::envelope::EventType;
use std::sync::Arc;
use std::time::Duration;

/// The user cancels the run when the client has read the engine's error: the error came first.
fn cancel_at_the_error(r: &Rig) -> Arc<Probe> {
    let canceller = r.canceller.clone();
    Arc::new(Probe {
        wire: Some(Arc::new(move |w| {
            if w.dir == Dir::FromEngine && w.msg.get("error").is_some() {
                canceller.cancel();
            }
        })),
        ..Probe::default()
    })
}

fn detail(r: &Rig) -> String {
    r.d.summary().detail.unwrap_or_default()
}

// ---- the cancel came first -----------------------------------------------------------------------------------------------------------

/// The message's cancel is on the wire when the user cancels the run, and the engine answers with the provider's error.
#[tokio::test(flavor = "multi_thread")]
async fn i1512_the_users_cancel_beside_a_waiting_message_is_the_users_stop() {
    for error in [DOWN, REFUSED] {
        let r = Setup::new(failing(error, "")).rig().await;
        let run = r.run(Vec::new(), Vec::new());
        cut(&r, FIRST, 1).await;
        r.canceller.cancel();
        run.await.unwrap();
        let s = r.d.summary();
        assert_eq!(s.outcome, DirectOutcome::StoppedByUser, "{}", r.why());
        assert_eq!(s.label, "Cline stopped: you stopped the run");
        assert_eq!(s.fault_hint, None);
        assert!(
            detail(&r).starts_with("the user's cancel came first"),
            "{}",
            detail(&r)
        );
        assert_eq!(r.d.prompts_received().len(), 1, "{}", r.why());
    }
}

// ---- the error came first ------------------------------------------------------------------------------------------------------------

/// A failure that ends the run keeps its label and its words, and the line says that the cancel followed.
#[tokio::test(flavor = "multi_thread")]
async fn i1512_an_error_before_the_cancel_keeps_its_words_and_names_the_cancel() {
    let r = Setup::new(failing(REFUSED, "")).rig().await;
    r.run(vec![cancel_at_the_error(&r)], Vec::new())
        .await
        .unwrap();
    let s = r.d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedProviderError,
        "{}",
        r.why()
    );
    let d = detail(&r);
    assert!(
        d.starts_with("engine error -32603: Internal error: You don't have access to the model")
            && d.ends_with("model ID. The user's cancel followed this failure."),
        "{d}"
    );
}

/// A failure the run would have retried: the cancel ends the wait, so it is the user's stop, and the line keeps the error's words.
#[tokio::test(flavor = "multi_thread")]
async fn i1512_a_cancel_in_the_wait_after_an_error_keeps_the_errors_words() {
    let mut setup = Setup::new(failing(DOWN, ""));
    setup.pause = Duration::from_secs(60);
    let r = setup.rig().await;
    r.run(vec![cancel_at_the_error(&r)], Vec::new())
        .await
        .unwrap();
    let s = r.d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedByUser, "{}", r.why());
    assert_eq!(s.stop_reason.as_deref(), Some("cancelled"));
    let d = detail(&r);
    assert!(
        d.starts_with("the user's cancel followed this failure")
            && d.contains("Service unavailable"),
        "{d}"
    );
}

/// The run asked its user what to do about the failure, and the user cancelled it.
#[tokio::test(flavor = "multi_thread")]
async fn i1512_a_cancel_of_the_question_after_an_error_keeps_the_errors_words() {
    let mut setup = Setup::new(failing(REFUSED, ""));
    setup.window = Some(60);
    let r = setup.rig().await;
    let run = r.run(Vec::new(), Vec::new());
    until(
        "the question",
        30,
        || {
            r.d.events_of(EventType::TurnProgress)
                .iter()
                .any(|v| v["kind"] == "needs-input")
        },
        || r.why(),
    )
    .await;
    r.canceller.cancel();
    run.await.unwrap();
    assert_eq!(r.d.summary().outcome, DirectOutcome::StoppedByUser);
    let d = detail(&r);
    assert!(
        d.starts_with("the user's cancel followed this failure")
            && d.contains("You don't have access to the model"),
        "{d}"
    );
}

// ---- the model was writing when the message cut it ------------------------------------------------------------------------------------

/// Every prompt fails until one is cut. The model writes a word at the start of each, so a cut prompt was answered; the engine hears the cancel
/// and answers it with `cancelled` 1.5 s later. A prompt cut before any word: `i1512_work_gives_the_retries_back.rs`.
fn hears_the_cancel(work_ms: u64) -> String {
    directive(&format!(
        r#"{{"work_ms": {work_ms}, "cancel_reply_ms": 1500, "error": {DOWN}, "repeat": 9}}"#
    ))
}

/// The message's own prompt fails too, and `more` of the resumes after it.
fn failing_message(more: u32) -> String {
    format!(r#"Use the second fixture @fake{{"work_ms": 40, "error": {DOWN}, "repeat": {more}}}"#)
}

/// With two resumes: the first went to the prompt the message cut, and the model answered there, so the message's prompt has two again.
#[tokio::test(flavor = "multi_thread")]
async fn i1512_an_answer_in_a_cut_prompt_refills_the_retry_budget() {
    let mut setup = Setup::new(hears_the_cancel(2000));
    setup.retries = 2;
    let r = setup.rig().await;
    let run = r.run(Vec::new(), Vec::new());
    cut(&r, &failing_message(9), 2).await;
    run.await.unwrap();
    assert!(
        r.engine_log().contains("stop=cancelled"),
        "TRIGGER PRESENT: the engine acknowledged the cancel: {}",
        r.why()
    );
    assert_eq!(
        r.d.prompts_received().len(),
        5,
        "the prompt, its resume that the message cut, the message and two resumes: {}",
        r.why()
    );
    assert_eq!(r.d.summary().outcome, DirectOutcome::StoppedProviderError);
}

/// Every route was down and the run said so. The cut prompt shows an answer, so it closes the notice; the failure of the message's prompt comes after.
#[tokio::test(flavor = "multi_thread")]
async fn i1512_an_answer_in_a_cut_prompt_closes_the_outage_notice() {
    let mut setup = Setup::new(hears_the_cancel(1000));
    setup.retries = 1;
    setup.failover = vec![spec(OPUS_GLOBAL)];
    let r = setup.rig().await;
    let run = r.run(Vec::new(), Vec::new());
    until(
        "the first prompt after the outage notice to be open",
        60,
        || count(&r.engine_log(), "prompt-open") >= 5,
        || r.why(),
    )
    .await;
    cut(&r, &failing_message(0), 5).await;
    run.await.unwrap();
    let kinds: Vec<String> =
        r.d.events_of(EventType::TurnProgress)
            .iter()
            .map(|v| v["kind"].as_str().unwrap_or_default().to_string())
            .collect();
    let at = |kind: &str| kinds.iter().rposition(|k| k.starts_with(kind));
    assert!(at("needs-input").is_some(), "TRIGGER PRESENT: {kinds:?}");
    let closed: Vec<usize> = (0..kinds.len())
        .filter(|i| kinds[*i] == "input-closed")
        .collect();
    assert_eq!(closed.len(), 1, "{kinds:?}");
    assert!(
        Some(closed[0]) < at("provider-"),
        "the notice closes at the answer, before the last failure: {kinds:?}"
    );
    assert_eq!(r.d.summary().outcome, DirectOutcome::ReportedDone);
}
