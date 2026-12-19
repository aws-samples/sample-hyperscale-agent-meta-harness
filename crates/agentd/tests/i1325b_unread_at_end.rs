//! Issue 1325 (the second run): the end of a run names each message the engine took behind its own round and never reached, and the
//! control plane's record of that message says so. The messages module as a hook, against the server model (`MemoryStore`), with the
//! observer's log of the engine's runs in a scratch file (`Wiring::rounds`):
//!
//! - a message nothing counts runs for (the engine has no log of its runs) is named at the end in its own words: it "may not have been
//!   read" (no run count says whether the engine reached it), never "not read";
//! - of two messages taken behind one round, the first that a run began for is settled and the second is named (the two branches of
//!   `Inner::name_unread_at_end`: one the engine reached is logged, one it never reached is named).
//!
//! The control plane holds such a message `delivered` (its prompt went out). The close also marks its record not read (the outcome
//! `not-read`, tested in `d1325bfix_not_read_at_end.rs`); the notice is the run's word about it, and `ham watch` reads both.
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
        "i1325b-rounds-{name}-{}-{}.jsonl",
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

/// The observer writes the start and the end line of run `n`, whose input carried the message `id` (the identity read: the observer
/// names the ids of the harness's marks in a run's input on both lines of that run).
fn run_naming(file: &std::path::Path, n: u32, id: &str) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .unwrap();
    let run = format!("run-{n}");
    writeln!(
        f,
        "{}",
        json!({"ev": "start", "n": n, "t": 1, "runId": run, "messageIds": [id]})
    )
    .unwrap();
    writeln!(
        f,
        "{}",
        json!({"ev": "end", "n": n, "t": 2, "runId": run, "messageIds": [id], "status": "completed", "iterations": 1, "text": "ok"})
    )
    .unwrap();
}

/// A turn end while another module said the engine works by itself (the goal plugin's follow-up rounds).
async fn turn_end_while_the_engine_works(r: &Rig) -> TurnVote {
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
    match turn_end_while_the_engine_works(r).await {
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

/// Issue 1325: the engine has no log of its runs, so nothing counts whether it reached a message it took behind its round. When the run ends
/// before a turn end could send it again (another module's stop, such as the goal loop's brake, ends the run), the user is told once that
/// the message may not have been read, with the mark `read: unknown`; no notice says "not read" of a message nothing could count.
#[tokio::test]
async fn i1325b_a_message_with_no_run_count_is_named_at_the_end_as_one_that_may_not_have_been_read()
{
    let r = rig(None).await;
    r.hook.on_event(&Event::PromptSent(PromptSent {
        no: 1,
        session_id: "s1",
        text: "the task",
        origin: None,
    }));
    taken_behind_the_round(&r, "m1", "also update the README", 2).await;
    // TRIGGER PRESENT: the module remembers the message as taken behind the round, with no count of the engine's runs.
    assert!(
        r.log
            .lines()
            .iter()
            .any(|l| l.contains("message m1 went out while the engine worked by itself")),
        "{:?}",
        r.log.lines()
    );
    r.hook.close().await;
    let told = not_read(&r);
    assert_eq!(told.len(), 1, "{told:?}\n{:?}", r.log.lines());
    assert_eq!(told[0]["messageId"], "m1", "{told:?}");
    assert_eq!(told[0]["read"], "unknown", "{told:?}");
    let detail = told[0]["detail"].as_str().unwrap();
    assert!(detail.starts_with("may not have been read"), "{detail}");
    assert!(!detail.starts_with("not read"), "{detail}");
    // The close is idempotent: a second close names nothing again.
    r.hook.close().await;
    assert!(not_read(&r).is_empty());
}

/// Of two messages taken behind one round, the engine began one run after it took them: it reached the first, and its loop ended before
/// the second. The run ends before a turn end (the goal loop's brake): the first is settled in the log and the second is named once, as
/// not read. (The branches of `Inner::name_unread_at_end` for a message that was reached and one that was not.)
#[tokio::test]
async fn i1325b_at_the_end_the_first_of_two_messages_the_engine_reached_is_settled_and_the_second_is_named()
 {
    let file = scratch("two");
    let r = rig(Some(&file)).await;
    r.hook.on_event(&Event::PromptSent(PromptSent {
        no: 1,
        session_id: "s1",
        text: "the task",
        origin: None,
    }));
    run_line(&file, "start", 1);
    run_line(&file, "end", 1);
    run_line(&file, "start", 2);
    taken_behind_the_round(&r, "m1", "also update the README", 2).await;
    taken_behind_the_round(&r, "m2", "and the changelog", 3).await;
    // One run began after the two were taken: it was the first message's.
    run_line(&file, "end", 2);
    run_naming(&file, 3, "m1");
    r.hook.close().await;
    let lines = r.log.lines();
    assert!(
        lines.iter().any(|l| l.contains(
            "message m1: a run of the engine that carried this message by its id ended completed; no count of rounds decides it, and nothing is sent again"
        )),
        "{lines:?}"
    );
    let told = not_read(&r);
    let ids: Vec<&str> = told
        .iter()
        .filter_map(|v| v["messageId"].as_str())
        .collect();
    assert_eq!(ids, ["m2"], "{told:?}\n{lines:?}");
    assert_eq!(
        told[0]["detail"], "not read; the run ended before this message was reached",
        "{told:?}"
    );
    assert!(told[0].get("read").is_none(), "{told:?}");
    let _ = std::fs::remove_file(&file);
}
