//! Issue 1325: the mark not-read of a message must not race the acknowledgement of its delivery. The close owes the outcome `not-read`
//! (`Inner::name_unread_at_end`) before it waits for the acknowledgements in flight (`flush_for`, 2 s) and settles what is owed. The control
//! plane takes `not-read` only for a delivered message: posted while the message is still `dispatching` it is refused for good
//! (bad-transition, which agentd does not try again), and the record ends delivered with no mark. So the not-read goes out after the
//! `submitted` of the same message: it waits while that acknowledgement is in flight past the flush bound, and it follows an
//! acknowledgement that failed and became owed after it. The module as a hook, against the server model (`MemoryStore`), which refuses
//! `not-read` on a message that is not delivered as the ledger does.
#![allow(clippy::unwrap_used)]

use agentd::acp::Watched;
use agentd::direct::classify::{PromptDone, RawEnd, classify};
use agentd::direct::hooks::{
    DirectHook, DriverCtl, Event, PromptReplied, PromptSent, SessionStarted, TurnEnd, TurnVote,
};
use agentd::direct::messages::{
    MemoryStore, Message, MessagesHook, Mode, Op, Settings, State, Wiring,
};
use agentd::logging::MemoryLog;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

struct Rig {
    hook: Arc<MessagesHook>,
    store: Arc<MemoryStore>,
    log: Arc<MemoryLog>,
}

/// The module bound to a run whose observer counts the engine's runs in `rounds`; the run's first prompt went out.
async fn rig(rounds: &std::path::Path, settings: Settings) -> Rig {
    let store = MemoryStore::new();
    let hook = MessagesHook::new(store.clone(), settings);
    let log = MemoryLog::new();
    let (_cancel, rx) = watch::channel(false);
    hook.bind(Wiring::new(DriverCtl::new(), rx, log.clone()).with_rounds(rounds.to_path_buf()));
    hook.on_event(&Event::SessionStarted(SessionStarted {
        session_id: "s1",
        number: 1,
        response: &json!({}),
        cwd: "/w",
        trigger: None,
    }));
    hook.flush().await;
    hook.on_event(&Event::PromptSent(PromptSent {
        no: 1,
        session_id: "s1",
        text: "the task",
        origin: None,
    }));
    Rig { hook, store, log }
}

fn scratch(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "i1325-ack-rounds-{name}-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

/// The observer writes that run `n` of the engine began, or ended.
fn run_line(file: &std::path::Path, ev: &str, n: u32) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .unwrap();
    let line = if ev == "start" {
        json!({"ev": "start", "n": n, "t": 1})
    } else {
        json!({"ev": "end", "n": n, "t": 2, "status": "completed", "iterations": 1, "text": "ok"})
    };
    writeln!(f, "{line}").unwrap();
}

/// A turn end while another module says the engine works by itself (the goal plugin's follow-up rounds).
async fn turn_end_while_working(r: &Rig) -> TurnVote {
    let raw = RawEnd {
        watched: Watched::Done(Ok(PromptDone {
            stop_reason: "end_turn".into(),
            usage: None,
        })),
        cancel_sent: false,
        message: "I made the change.".into(),
        setup_error: None,
    };
    let classified = classify(&raw);
    let end = TurnEnd {
        n: 1,
        session_id: Some("s1"),
        session: 1,
        raw: &raw,
        classified: &classified,
        files_changed: Some(1),
        interrupted: false,
        engine_working: true,
        time_left: Duration::from_secs(10_000),
        tool_calls: 2,
    };
    r.hook.on_turn_end(&end).await
}

/// Message `id` is accepted, voted at a turn end while the engine works by itself, and taken by the engine behind its round as prompt
/// `no`. Its acknowledgement (`submitted`) is queued; the test does not wait for it.
async fn taken_behind_the_round(r: &Rig, id: &str, text: &str, no: u32) {
    r.store
        .accept(Message {
            id: id.into(),
            text: text.into(),
            mode: Mode::Next,
            epoch: "s1".into(),
            seq: 0,
        })
        .unwrap();
    r.hook.offer(r.store.handout());
    match turn_end_while_working(r).await {
        TurnVote::Prompt(t) => assert_eq!(t, text),
        other => panic!("{other:?}"),
    }
    r.hook.on_event(&Event::PromptSent(PromptSent {
        no,
        session_id: "s1",
        text,
        origin: None,
    }));
    r.hook.on_event(&Event::PromptReplied(PromptReplied {
        no,
        session_id: "s1",
        stop_reason: Some("end_turn"),
        usage: None,
        error: None,
    }));
}

/// The engine began no run after it took the message and the run ends. The acknowledgement of its prompt is still in flight when the
/// close's flush bound (2 s) runs out: it reaches the store after 3 s. The not-read waits for it, reaches the store after it, and the
/// record ends delivered in its turn and marked not read.
#[tokio::test]
async fn i1325_a_not_read_waits_for_an_acknowledgement_in_flight_past_the_flush_bound() {
    let file = scratch("in-flight");
    let r = rig(&file, Settings::for_tests()).await;
    run_line(&file, "start", 1);
    r.store.delay(Op::Submitted, Duration::from_secs(3));
    taken_behind_the_round(&r, "m1", "also update the README", 2).await;
    run_line(&file, "end", 1);
    r.hook.close().await;
    let calls = r.store.calls();
    let submitted = calls.iter().position(|c| c == "submitted m1 2");
    let not_read = calls.iter().rposition(|c| c == "not-read m1");
    assert!(
        submitted.is_some() && not_read.is_some() && submitted < not_read,
        "the not-read reaches the store after the submitted: {calls:?}\n{:?}",
        r.log.lines()
    );
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 2 }));
    assert!(
        r.store.not_read("m1"),
        "the record is marked not read: {calls:?}\n{:?}",
        r.log.lines()
    );
    let _ = std::fs::remove_file(&file);
}

/// The acknowledgement of the prompt fails once (retryable, one attempt a call) while the close runs, after the close owed the not-read:
/// the acknowledgement becomes owed behind the not-read. The close settles the acknowledgement first and the not-read after it, and the
/// record ends delivered and marked not read.
#[tokio::test]
async fn i1325_a_not_read_follows_an_acknowledgement_that_failed_at_the_close() {
    let file = scratch("failed");
    let settings = Settings {
        retries: 1,
        ..Settings::for_tests()
    };
    let r = rig(&file, settings).await;
    run_line(&file, "start", 1);
    // The call waits before it fails, so it fails after the close named the message not read.
    r.store.delay(Op::Submitted, Duration::from_millis(500));
    r.store.fail(Op::Submitted, 1);
    taken_behind_the_round(&r, "m1", "also update the README", 2).await;
    run_line(&file, "end", 1);
    r.hook.close().await;
    let calls = r.store.calls();
    let first = calls.iter().position(|c| c == "submitted m1 2");
    let again = calls.iter().rposition(|c| c == "submitted m1 2");
    let not_read = calls.iter().rposition(|c| c == "not-read m1");
    assert!(
        first.is_some() && first != again,
        "the acknowledgement failed once and was posted again: {calls:?}\n{:?}",
        r.log.lines()
    );
    assert!(
        not_read.is_some() && again < not_read,
        "the not-read reaches the store after the submitted that went through: {calls:?}\n{:?}",
        r.log.lines()
    );
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 2 }));
    assert!(
        r.store.not_read("m1"),
        "the record is marked not read: {calls:?}\n{:?}",
        r.log.lines()
    );
    let _ = std::fs::remove_file(&file);
}

/// The history of the test store lists a delivered message the run marked not read among the unconfirmed ones, as the ledger does
/// (`Ledger::delivered`): a later session is told it as handed over and not confirmed, never as read.
#[tokio::test]
async fn i1325_the_history_lists_a_message_marked_not_read_as_unconfirmed() {
    use agentd::direct::messages::MessageStore;
    let file = scratch("history");
    let r = rig(&file, Settings::for_tests()).await;
    run_line(&file, "start", 1);
    taken_behind_the_round(&r, "m1", "also update the README", 2).await;
    run_line(&file, "end", 1);
    r.hook.close().await;
    assert!(r.store.not_read("m1"), "{:?}", r.store.calls());
    let h = r.store.delivered().await.unwrap();
    let delivered: Vec<&str> = h.messages.iter().map(|m| m.id.as_str()).collect();
    let unconfirmed: Vec<&str> = h.unconfirmed.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        (delivered, unconfirmed),
        (vec![], vec!["m1"]),
        "a message marked not read is unconfirmed, not delivered"
    );
    let _ = std::fs::remove_file(&file);
}

/// The acknowledgement is still in flight after the flush and the wait of the close (4.5 s against 2 s and 2 s). The not-read stays owed
/// while it is: no `not-read` reaches the store before the `submitted` of its message, which the control plane would refuse for good. (The
/// terminal seal then finds the message still dispatching; what it does with it is the seal's rule, not this one.)
#[tokio::test]
async fn i1325_a_not_read_is_never_posted_before_an_acknowledgement_still_in_flight() {
    let file = scratch("past-the-wait");
    let r = rig(&file, Settings::for_tests()).await;
    run_line(&file, "start", 1);
    r.store.delay(Op::Submitted, Duration::from_millis(4_500));
    taken_behind_the_round(&r, "m1", "also update the README", 2).await;
    run_line(&file, "end", 1);
    r.hook.close().await;
    // The acknowledgement lands after the close's settling.
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    let calls = r.store.calls();
    let submitted = calls.iter().position(|c| c == "submitted m1 2");
    let first_not_read = calls.iter().position(|c| c == "not-read m1");
    assert!(
        submitted.is_some(),
        "the acknowledgement reached the store: {calls:?}"
    );
    assert!(
        first_not_read.is_none_or(|n| Some(n) > submitted),
        "a not-read went out before the submitted of its message: {calls:?}\n{:?}",
        r.log.lines()
    );
    let _ = std::fs::remove_file(&file);
}
