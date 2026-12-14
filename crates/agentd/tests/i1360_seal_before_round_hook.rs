//! Issue 1360: the messages module at the seal the review round follows, called the way the seam calls it, against the server model
//! (`MemoryStore`), without a driver. With nothing to send it asks the store no seal and admission stays open; a `now` message that comes
//! while the round's prompt is open starts no interrupt; once the round's turn has ended, a `now` message interrupts again as before; a
//! spent allowance seals at once; the seal after the round closes admission.
#![allow(clippy::unwrap_used)]

use agentd::acp::Watched;
use agentd::direct::classify::{PromptDone, RawEnd, classify};
use agentd::direct::hooks::{
    DirectHook, DriverCtl, Event, PromptReplied, PromptSent, SessionStarted, TurnEnd, TurnVote,
};
use agentd::direct::messages::{MemoryStore, Message, MessagesHook, Mode, Settings, Wiring};
use agentd::logging::MemoryLog;
use harness_protocol::common::Usage;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

struct Rig {
    hook: Arc<MessagesHook>,
    store: Arc<MemoryStore>,
    log: Arc<MemoryLog>,
    _cancel: watch::Sender<bool>,
}

async fn rig(settings: Settings) -> Rig {
    let store = MemoryStore::new();
    let hook = MessagesHook::new(store.clone(), settings);
    let log = MemoryLog::new();
    let (cancel, rx) = watch::channel(false);
    hook.bind(Wiring::new(DriverCtl::new(), rx, log.clone()));
    hook.on_event(&Event::SessionStarted(SessionStarted {
        session_id: "s1",
        number: 1,
        response: &json!({}),
        cwd: "/w",
        trigger: None,
    }));
    hook.flush().await;
    Rig {
        hook,
        store,
        log,
        _cancel: cancel,
    }
}

fn raw() -> RawEnd {
    RawEnd {
        watched: Watched::Done(Ok(PromptDone {
            stop_reason: "end_turn".into(),
            usage: None,
        })),
        cancel_sent: false,
        message: "DONE: the work is finished.".into(),
        setup_error: None,
    }
}

impl Rig {
    fn prompt(&self, no: u32, text: &str) {
        self.prompt_by(no, text, None);
    }

    /// A prompt that the module `origin` voted (`PromptSent::origin`), or one of the harness's own (`None`).
    fn prompt_by(&self, no: u32, text: &str, origin: Option<&str>) {
        self.hook.on_event(&Event::PromptSent(PromptSent {
            no,
            session_id: "s1",
            text,
            origin,
        }));
        // The engine worked for the prompt (an update and some usage), so the tripwire of an answer from the engine's queue stays quiet.
        self.hook.on_wire(&agentd::direct::hooks::Wire {
            seq: u64::from(no),
            dir: agentd::acp::Dir::FromEngine,
            msg: &json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s1", "update": {"sessionUpdate": "agent_message_chunk"}}}),
            stale: false,
        });
        self.hook.on_event(&Event::PromptReplied(PromptReplied {
            no,
            session_id: "s1",
            stop_reason: Some("end_turn"),
            usage: Some(Usage {
                input_tokens: 10,
                output_tokens: 5,
                ..Usage::default()
            }),
            error: None,
        }));
    }

    async fn ask(&self, what: &str) -> TurnVote {
        let raw = raw();
        let classified = classify(&raw);
        let end = TurnEnd {
            n: 1,
            session_id: Some("s1"),
            session: 1,
            raw: &raw,
            classified: &classified,
            files_changed: Some(1),
            interrupted: false,
            engine_working: false,
            time_left: Duration::from_secs(10_000),
            tool_calls: 2,
        };
        match what {
            "turn_end" => self.hook.on_turn_end(&end).await,
            "before_round" => self.hook.on_seal_before_round(&end).await,
            _ => self.hook.on_seal(&end).await,
        }
    }

    fn accept(&self, id: &str, mode: Mode) {
        self.store
            .accept(Message {
                id: id.into(),
                text: format!("message {id}"),
                mode,
                epoch: "s1".into(),
                seq: 0,
            })
            .unwrap();
    }

    /// A `now` message handed out while a prompt is open; true when the module started an interrupt for it (its claim reached the store).
    async fn now_while_open_interrupts(&self, id: &str) -> bool {
        self.accept(id, Mode::Now);
        self.hook.pretend_prompt_open(true);
        self.hook.offer(self.store.handout());
        let want = format!("claim {id}");
        for _ in 0..50 {
            if self.store.calls().iter().any(|c| c.starts_with(&want)) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.hook.pretend_prompt_open(false);
        false
    }

    fn seals(&self) -> Vec<String> {
        self.store
            .calls()
            .into_iter()
            .filter(|c| c.starts_with("seal "))
            .collect()
    }
}

#[tokio::test]
async fn i1360_with_nothing_pending_the_seal_before_the_round_asks_no_seal_and_admission_stays_open()
 {
    let r = rig(Settings::for_tests()).await;
    r.prompt(1, "the task");
    assert_eq!(r.ask("turn_end").await, TurnVote::Done);
    assert_eq!(r.ask("before_round").await, TurnVote::Done);
    assert!(r.seals().is_empty(), "{:?}", r.store.calls());
    assert!(r.store.admission_open());
    // The seal after the round closes admission.
    r.prompt(2, "the review prompt");
    assert_eq!(r.ask("turn_end").await, TurnVote::Done);
    assert_eq!(r.ask("seal").await, TurnVote::Done);
    assert_eq!(r.seals(), vec!["seal s1 normal".to_string()]);
    assert!(!r.store.admission_open());
}

#[tokio::test]
async fn i1360_a_message_pending_at_the_seal_before_the_round_goes_out_as_at_any_seal() {
    let r = rig(Settings::for_tests()).await;
    r.prompt(1, "the task");
    assert_eq!(r.ask("turn_end").await, TurnVote::Done);
    r.accept("m1", Mode::Next);
    r.hook.offer(r.store.handout());
    assert_eq!(
        r.ask("before_round").await,
        TurnVote::Prompt("message m1".into())
    );
    assert!(r.seals().is_empty(), "{:?}", r.store.calls());
    assert!(r.store.admission_open());
}

#[tokio::test]
async fn i1360_a_spent_allowance_seals_at_the_seal_before_the_round() {
    let mut s = Settings::for_tests();
    s.max_turns = Some(0);
    let r = rig(s).await;
    r.prompt(1, "the task");
    assert_eq!(r.ask("turn_end").await, TurnVote::Done);
    assert_eq!(r.ask("before_round").await, TurnVote::Done);
    assert_eq!(r.seals(), vec!["seal s1 limit-reached".to_string()]);
    assert!(!r.store.admission_open());
}

#[tokio::test]
async fn i1360_a_now_message_interrupts_nothing_during_the_round_and_interrupts_again_after_its_turn_end()
 {
    let r = rig(Settings::for_tests()).await;
    r.prompt(1, "the task");
    assert_eq!(r.ask("turn_end").await, TurnVote::Done);
    assert_eq!(r.ask("before_round").await, TurnVote::Done);
    assert!(
        !r.now_while_open_interrupts("m1").await,
        "a now message started an interrupt during the review round: {:?}",
        r.store.calls()
    );
    // The round's turn ends: the message goes out as the prompt after it.
    r.prompt(2, "the review prompt");
    assert_eq!(
        r.ask("turn_end").await,
        TurnVote::Prompt("message m1".into())
    );
    r.prompt(3, "message m1");
    // A later turn is no review round: a now message interrupts again.
    assert!(
        r.now_while_open_interrupts("m2").await,
        "after the round's turn end a now message no longer interrupts: {:?} {:?}",
        r.store.calls(),
        r.log.lines()
    );
}

#[tokio::test]
async fn i1360_a_prompt_that_is_no_review_round_after_the_seal_before_it_lets_a_now_message_interrupt()
 {
    // The seal before the round found nothing pending, and then another module's prompt went out instead of the round (the goal
    // module's continue): that prompt is no review round, so a `now` message during it interrupts as it does in any turn.
    let r = rig(Settings::for_tests()).await;
    r.prompt(1, "the task");
    assert_eq!(r.ask("turn_end").await, TurnVote::Done);
    assert_eq!(r.ask("before_round").await, TurnVote::Done);
    r.prompt_by(2, "continue with the goal", Some("goal"));
    assert!(
        r.now_while_open_interrupts("m1").await,
        "TRIGGER PRESENT: a now message during a prompt that is no review round waits for the turn end: {:?} {:?}",
        r.store.calls(),
        r.log.lines()
    );
}
