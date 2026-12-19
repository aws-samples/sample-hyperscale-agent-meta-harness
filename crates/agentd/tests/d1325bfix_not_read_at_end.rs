//! Review of issue 1325's second run (findings 2, 3, 5 and 6): what the run's end says of a message the engine took behind its own round,
//! and what the control plane's record of it says. The messages module as a hook, against the server model (`MemoryStore`), with the
//! observer's log of the engine's runs in a scratch file (`Wiring::rounds`), and the module's production store over a scripted transport.
//!
//! - Finding 2: a message the run names not read reaches its record as never sent: the close posts the outcome `not-read`
//!   (`MessageStore::not_read`, the store's call `not-read <id>`), and the record is marked not read (it stays delivered in its turn: the prompt did go out). A message
//!   nothing counted runs for may have been read and keeps its record unmarked.
//! - Finding 3: a message that waited behind one voted again was shown unread by a count; the close names it "not read", not "may not have
//!   been read".
//! - Finding 5: the may-not-have-been-read words name no engine.
//! - Finding 6: a message remembered for session 1 is neither settled nor named at a close in session 2.
#![allow(clippy::unwrap_used)]

use agentd::acp::Watched;
use agentd::direct::classify::{PromptDone, RawEnd, classify};
use agentd::direct::hooks::{
    DirectHook, DriverCtl, Event, PromptReplied, PromptSent, SessionStarted, TurnEnd, TurnVote,
};
use agentd::direct::messages::{MemoryStore, Message, MessagesHook, Mode, Settings, State, Wiring};
use agentd::events::EventRecorder;
use agentd::logging::MemoryLog;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

const NOT_READ: &str = "not read; the run ended before this message was reached";
const MAYBE: &str =
    "may not have been read; the run ended and nothing counted whether this message was reached";

struct Rig {
    hook: Arc<MessagesHook>,
    store: Arc<MemoryStore>,
    log: Arc<MemoryLog>,
    events: Arc<EventRecorder>,
}

/// The module bound to a run; `rounds` is the observer's log of the engine's runs, `None` for an engine that has none.
async fn rig(rounds: Option<&std::path::Path>) -> Rig {
    let store = MemoryStore::new();
    let hook = MessagesHook::new(store.clone(), Settings::for_tests());
    let log = MemoryLog::new();
    let events = EventRecorder::new("01M9P0R1B2C3D4E5F6G7H8J9KM", "direct");
    let (_cancel, rx) = watch::channel(false);
    let mut w = Wiring::new(DriverCtl::new(), rx, log.clone()).with_events(events.clone());
    if let Some(r) = rounds {
        w = w.with_rounds(r.to_path_buf());
    }
    hook.bind(w);
    session(&hook, "s1", 1);
    hook.flush().await;
    Rig {
        hook,
        store,
        log,
        events,
    }
}

fn session(hook: &MessagesHook, id: &str, number: u32) {
    hook.on_event(&Event::SessionStarted(SessionStarted {
        session_id: id,
        number,
        response: &json!({}),
        cwd: "/w",
        trigger: None,
    }));
}

fn scratch(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "d1325bfix-rounds-{name}-{}-{}.jsonl",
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

/// A turn end; `working` says whether another module said the engine works by itself (the goal plugin's follow-up rounds).
async fn turn_end(r: &Rig, working: bool) -> TurnVote {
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
        engine_working: working,
        time_left: Duration::from_secs(10_000),
        tool_calls: 2,
    };
    r.hook.on_turn_end(&end).await
}

/// The driver sends `text` as prompt `no` and the engine answers at once with no work: it put the prompt in its own queue.
fn queued_answer(r: &Rig, no: u32, text: &str) {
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

/// Message `id` is accepted, voted at a turn end while the engine works by itself, and taken by the engine behind its round.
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
    match turn_end(r, true).await {
        TurnVote::Prompt(t) => assert_eq!(t, text),
        other => panic!("{other:?}"),
    }
    queued_answer(r, no, text);
    r.hook.flush().await;
    assert_eq!(r.store.state(id), Some(State::Delivered { turn: no }));
}

/// The notices the user receives about a message the engine never reached (`turn.progress`, kind `notify`, reason `message-not-read`).
fn not_read(r: &Rig) -> Vec<Value> {
    r.events
        .drain()
        .into_iter()
        .filter_map(|e| match e.payload {
            harness_protocol::envelope::Payload::Inline { value } => Some(value),
            _ => None,
        })
        .filter(|v| v["kind"] == "notify" && v["reason"] == "message-not-read")
        .collect()
}

fn first_prompt(r: &Rig) {
    r.hook.on_event(&Event::PromptSent(PromptSent {
        no: 1,
        session_id: "s1",
        text: "the task",
        origin: None,
    }));
}

/// The module posted the outcome not-read for `id` (`MessageStore::not_read`).
fn posted_not_read(r: &Rig, id: &str) -> bool {
    r.store
        .calls()
        .iter()
        .any(|c| *c == format!("not-read {id}"))
}

/// Finding 2: the engine began no run after it took the message, and another module's stop ends the run before a turn end could send it
/// again. The close names it not read, and the control plane's record of it says never sent.
#[tokio::test]
async fn d1325bfix_a_message_the_run_names_not_read_is_recorded_never_sent_at_the_close() {
    let file = scratch("record");
    let r = rig(Some(&file)).await;
    first_prompt(&r);
    run_line(&file, "start", 1);
    taken_behind_the_round(&r, "m1", "also update the README", 2).await;
    run_line(&file, "end", 1);
    r.hook.close().await;
    let told = not_read(&r);
    assert_eq!(told.len(), 1, "{told:?}\n{:?}", r.log.lines());
    assert_eq!(told[0]["detail"], NOT_READ, "{told:?}");
    assert_eq!(
        r.store.state("m1"),
        Some(State::Delivered { turn: 2 }),
        "{:?}",
        r.store.calls()
    );
    assert!(posted_not_read(&r, "m1"), "{:?}", r.store.calls());
    // The close is idempotent: a second close posts nothing again.
    let calls = r.store.calls().len();
    r.hook.close().await;
    assert_eq!(r.store.calls().len(), calls, "{:?}", r.store.calls());
    let _ = std::fs::remove_file(&file);
}

/// Finding 2: a message nothing counted runs for may have been read: the close names it with `read: unknown`, and its record stays
/// delivered.
#[tokio::test]
async fn d1325bfix_a_message_nothing_counted_keeps_its_delivered_record_at_the_close() {
    let r = rig(None).await;
    first_prompt(&r);
    taken_behind_the_round(&r, "m1", "also update the README", 2).await;
    r.hook.close().await;
    let told = not_read(&r);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["read"], "unknown", "{told:?}");
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 2 }));
    assert!(!posted_not_read(&r, "m1"), "{:?}", r.store.calls());
}

/// Finding 5: the may-not-have-been-read words name no engine.
#[tokio::test]
async fn d1325bfix_the_words_of_a_message_that_may_not_have_been_read_name_no_engine() {
    let r = rig(None).await;
    first_prompt(&r);
    taken_behind_the_round(&r, "m1", "also update the README", 2).await;
    r.hook.close().await;
    let told = not_read(&r);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["detail"], MAYBE, "{told:?}");
}

/// Finding 3: two messages taken behind one round, and the engine began no run after: a count showed both unread. The turn end with an
/// idle engine sends the first again; before that send goes out another module's stop ends the run. The close names both "not read" (a
/// count showed it), never "may not have been read", and both records say never sent.
#[tokio::test]
async fn d1325bfix_messages_a_count_showed_unread_are_named_not_read_when_the_run_ends_before_the_second_send()
 {
    let file = scratch("again");
    let r = rig(Some(&file)).await;
    first_prompt(&r);
    run_line(&file, "start", 1);
    taken_behind_the_round(&r, "m1", "also update the README", 2).await;
    taken_behind_the_round(&r, "m2", "and the changelog", 3).await;
    run_line(&file, "end", 1);
    // TRIGGER PRESENT: the engine is idle and began no run after it took the two: the first goes out again.
    match turn_end(&r, false).await {
        TurnVote::Prompt(t) => assert_eq!(t, "also update the README"),
        other => panic!("{other:?}\n{:?}", r.log.lines()),
    }
    r.hook.close().await;
    let told = not_read(&r);
    let words: Vec<(&str, &str)> = told
        .iter()
        .map(|v| {
            (
                v["messageId"].as_str().unwrap(),
                v["detail"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        words,
        [("m1", NOT_READ), ("m2", NOT_READ)],
        "{told:?}\n{:?}",
        r.log.lines()
    );
    assert!(told.iter().all(|v| v.get("read").is_none()), "{told:?}");
    for id in ["m1", "m2"] {
        assert!(posted_not_read(&r, id), "{id}: {:?}", r.store.calls());
    }
    let _ = std::fs::remove_file(&file);
}

/// Finding 6: a message taken behind a round in session 1 is still remembered when a session-2 epoch is current at the close. A new
/// session's first prompt carries the record of the delivered messages, so the module neither settles nor names it, and its record keeps
/// what the run knew (delivered). The module drops the list when the session starts, before its close can see it; the epoch filter of
/// `Inner::name_unread_at_end` is a second guard behind that, which no event of the module reaches.
#[tokio::test]
async fn d1325bfix_a_message_of_session_1_is_neither_settled_nor_named_at_a_close_in_session_2() {
    let file = scratch("epoch");
    let r = rig(Some(&file)).await;
    first_prompt(&r);
    run_line(&file, "start", 1);
    taken_behind_the_round(&r, "m1", "also update the README", 2).await;
    run_line(&file, "end", 1);
    session(&r.hook, "s2", 2);
    r.hook.flush().await;
    r.hook.close().await;
    assert!(not_read(&r).is_empty(), "{:?}", r.log.lines());
    assert!(
        !r.log.lines().iter().any(|l| l.contains(
            "message m1: a run of the engine that carried this message by its id ended completed"
        )),
        "{:?}",
        r.log.lines()
    );
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 2 }));
    assert!(!posted_not_read(&r, "m1"), "{:?}", r.store.calls());
    let _ = std::fs::remove_file(&file);
}
