//! Issue 1233 (review): the seal of the turn end can itself be the terminal one (too little time is left for another message turn, or the
//! seal keeps returning messages the module cannot send). The messages that seal rejects with `run-sealed` are named as the close names
//! them: the module's log line and the summary's observation read the same id. The last test: the resume after the engine's own stop
//! carries a waiting message as the resume after a provider failure does.
#![allow(clippy::unwrap_used)]

use agentd::acp::Watched;
use agentd::direct::classify::{PromptDone, RawEnd, classify};
use agentd::direct::hooks::{DirectHook, DriverCtl, Event, SessionStarted, TurnEnd, TurnVote};
use agentd::direct::messages::{
    MemoryStore, Message, MessagesHook, Mode, RejectReason, Settings, State, Wiring,
};
use agentd::logging::MemoryLog;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

const MID: &str = "01M9AWGV9P6RPC7Y1PF66S6JJQ";

async fn rig(settings: Settings) -> (Arc<MessagesHook>, Arc<MemoryStore>, Arc<MemoryLog>) {
    let store = MemoryStore::new();
    let hook = MessagesHook::new(store.clone(), settings);
    let log = MemoryLog::new();
    let (_cancel, rx) = watch::channel(false);
    hook.bind(Wiring::new(DriverCtl::new(), rx, log.clone()));
    hook.on_event(&Event::SessionStarted(SessionStarted {
        session_id: "s1",
        number: 1,
        response: &json!({}),
        cwd: "/w",
        trigger: None,
    }));
    hook.flush().await;
    store
        .accept(Message {
            id: MID.into(),
            text: "Coordinator note".into(),
            mode: Mode::Next,
            epoch: "s1".into(),
            seq: 0,
        })
        .unwrap();
    hook.offer(store.handout());
    (hook, store, log)
}

async fn seal(hook: &MessagesHook, left: Duration) -> TurnVote {
    let raw = RawEnd {
        watched: Watched::Done(Ok(PromptDone {
            stop_reason: "end_turn".into(),
            usage: None,
        })),
        cancel_sent: false,
        message: "done".into(),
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
        engine_working: false,
        time_left: left,
        tool_calls: 1,
    };
    hook.on_seal(&end).await
}

fn named(log: &MemoryLog) -> bool {
    log.lines().iter().any(|l| {
        l.contains(MID)
            && l.contains(
                "not delivered: the run ended before this message went out (rejected, run-sealed)",
            )
    })
}

#[tokio::test]
async fn i1233_a_terminal_seal_at_the_turn_end_names_the_message_it_rejected() {
    // Less time is left than a message turn needs: the seal of the turn end is the terminal one.
    let mut s = Settings::for_tests();
    s.min_left = Duration::from_secs(300);
    let (hook, store, log) = rig(s).await;
    assert_eq!(seal(&hook, Duration::from_secs(10)).await, TurnVote::Done);
    // TRIGGER PRESENT: the seal of the turn end rejected the message, before any close.
    assert_eq!(
        store.state(MID),
        Some(State::Rejected(RejectReason::RunSealed)),
        "{:?}",
        store.calls()
    );
    assert!(named(&log), "{:?}", log.lines());
    // The close that follows seals nothing again and names the message no second time.
    hook.close().await;
    let times = log
        .lines()
        .iter()
        .filter(|l| l.contains(MID) && l.contains("not delivered"))
        .count();
    assert_eq!(times, 1, "{:?}", log.lines());
}

#[tokio::test]
async fn a_normal_seal_with_a_message_pending_names_nothing() {
    let (hook, _store, log) = rig(Settings::for_tests()).await;
    assert!(matches!(
        seal(&hook, Duration::from_secs(10_000)).await,
        TurnVote::Prompt(_)
    ));
    assert!(!named(&log), "{:?}", log.lines());
}

#[tokio::test]
async fn i1233_the_resume_after_the_engines_own_stop_carries_the_message_too() {
    use agentd::direct::hooks::{Hooks, PromptSent, resume_with};
    use agentd::direct::retry::RESUME_PROMPT_INTERRUPTED;
    let (hook, store, _log) = rig(Settings::for_tests()).await;
    let hooks = Hooks::new(vec![hook.clone() as Arc<dyn DirectHook>]);
    let prompt = hooks
        .resume(RESUME_PROMPT_INTERRUPTED, Duration::from_secs(10_000))
        .await;
    assert_eq!(
        prompt,
        resume_with(RESUME_PROMPT_INTERRUPTED, "Coordinator note")
    );
    assert_eq!(store.state(MID), Some(State::Dispatching));
    // The prompt that went out is the delivery, in its turn.
    hook.on_event(&Event::PromptSent(PromptSent {
        no: 2,
        session_id: "s1",
        text: &prompt,
        origin: None,
    }));
    hook.flush().await;
    assert_eq!(store.state(MID), Some(State::Delivered { turn: 2 }));
}

/// The seal of a spent allowance rejects with `continuation-limit`, and the message is named with that reason.
#[tokio::test]
async fn i1233_a_limit_reached_seal_names_the_message_with_its_reason() {
    let mut s = Settings::for_tests();
    s.max_turns = Some(0);
    let store = MemoryStore::new();
    let hook = MessagesHook::new(store.clone(), s);
    let log = MemoryLog::new();
    let (_cancel, rx) = watch::channel(false);
    hook.bind(Wiring::new(DriverCtl::new(), rx, log.clone()));
    hook.on_event(&Event::SessionStarted(SessionStarted {
        session_id: "s1",
        number: 1,
        response: &json!({}),
        cwd: "/w",
        trigger: None,
    }));
    hook.flush().await;
    // The first stop that looks like done starts the allowance of 0 turns; a message that arrives after it waits for the seal.
    assert_eq!(seal_or_end(&hook, false).await, TurnVote::Done);
    store
        .accept(Message {
            id: MID.into(),
            text: "Coordinator note".into(),
            mode: Mode::Next,
            epoch: "s1".into(),
            seq: 0,
        })
        .unwrap();
    hook.offer(store.handout());
    assert_eq!(seal_or_end(&hook, true).await, TurnVote::Done);
    // TRIGGER PRESENT: the seal of the turn end was the limit-reached one.
    assert!(
        store.calls().iter().any(|c| c == "seal s1 limit-reached"),
        "{:?}",
        store.calls()
    );
    assert_eq!(
        store.state(MID),
        Some(State::Rejected(RejectReason::ContinuationLimit))
    );
    assert!(
        log.lines().iter().any(|l| l.contains(MID)
            && l.contains("not delivered: the run ended before this message went out (rejected, continuation-limit)")),
        "{:?}",
        log.lines()
    );
}

async fn seal_or_end(hook: &MessagesHook, seal_it: bool) -> TurnVote {
    let raw = RawEnd {
        watched: Watched::Done(Ok(PromptDone {
            stop_reason: "end_turn".into(),
            usage: None,
        })),
        cancel_sent: false,
        message: "done".into(),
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
        engine_working: false,
        time_left: Duration::from_secs(10_000),
        tool_calls: 1,
    };
    if seal_it {
        hook.on_seal(&end).await
    } else {
        hook.on_turn_end(&end).await
    }
}
