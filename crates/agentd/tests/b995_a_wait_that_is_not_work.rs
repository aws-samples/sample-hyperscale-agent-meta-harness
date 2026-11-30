//! A wait that is not the engine at work (`TurnVote::WaitIdle`, `src/direct/hooks.rs`). A module that votes it asks the
//! driver to keep the run open while the module looks for something (the goal module's wait for a sign that the engine claimed
//! the goal). It does not say that the engine works by itself, as `TurnVote::Wait` does. These tests hold how `Hooks` merges the
//! two waits in one poll and what the poll tells the modules asked later and the driver. No engine: the modules here are fakes.
#![allow(clippy::unwrap_used)]

use agentd::BoxFuture;
use agentd::acp::Watched;
use agentd::direct::classify::{Classified, PromptDone, RawEnd, classify};
use agentd::direct::hooks::{DirectHook, Hooks, TurnEnd, TurnVote};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What each module was told about the engine, in the order asked.
type Told = Arc<Mutex<Vec<(&'static str, bool)>>>;

/// A fake module: it notes what the poll told it about the engine and answers with its one vote.
struct Fake {
    name: &'static str,
    vote: TurnVote,
    told: Told,
}

impl Fake {
    fn module(name: &'static str, vote: TurnVote, told: &Told) -> Arc<dyn DirectHook> {
        Arc::new(Self {
            name,
            vote,
            told: told.clone(),
        })
    }
}

impl DirectHook for Fake {
    fn name(&self) -> &'static str {
        self.name
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            self.told
                .lock()
                .unwrap()
                .push((self.name, end.engine_working));
            self.vote.clone()
        })
    }

    fn on_seal<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            self.told
                .lock()
                .unwrap()
                .push((self.name, end.engine_working));
            self.vote.clone()
        })
    }
}

fn answered() -> RawEnd {
    RawEnd {
        watched: Watched::Done(Ok(PromptDone {
            stop_reason: "end_turn".into(),
            usage: None,
        })),
        cancel_sent: false,
        message: "All done.".into(),
        setup_error: None,
    }
}

/// One poll of the turn end (or the seal): the vote, and what the poll says about the engine.
async fn poll(modules: Vec<Arc<dyn DirectHook>>, seal: bool) -> (TurnVote, bool) {
    let h = Hooks::new(modules);
    let raw = answered();
    let classified: Classified = classify(&raw);
    let end = TurnEnd {
        n: 1,
        session_id: Some("s1"),
        session: 1,
        raw: &raw,
        classified: &classified,
        files_changed: Some(2),
        interrupted: false,
        engine_working: false,
        time_left: Duration::from_secs(600),
        tool_calls: 3,
    };
    if seal {
        (h.seal(&end).await, false)
    } else {
        h.turn_end_heard(&end).await
    }
}

/// The engine works by itself.
fn work(ms: u64) -> TurnVote {
    TurnVote::Wait {
        until: Duration::from_millis(ms),
    }
}

/// The module waits for something of its own; the engine is not seen at work.
fn idle(ms: u64) -> TurnVote {
    TurnVote::WaitIdle {
        until: Duration::from_millis(ms),
    }
}

fn told() -> Told {
    Arc::default()
}

#[tokio::test]
async fn b995_a_wait_that_is_not_work_is_kept_and_the_poll_does_not_say_that_the_engine_works() {
    let t = told();
    let (vote, working) = poll(
        vec![
            Fake::module("goal", idle(2_000), &t),
            Fake::module("messages", TurnVote::Done, &t),
        ],
        false,
    )
    .await;
    assert_eq!(vote, idle(2_000));
    assert!(!working, "the poll said that the engine works by itself");
    assert_eq!(
        *t.lock().unwrap(),
        [("goal", false), ("messages", false)],
        "the module asked after the wait was told that the engine works"
    );
}

/// The control: a work wait tells the modules asked after it, and the driver, that the engine works.
#[tokio::test]
async fn b995_a_work_wait_still_tells_later_modules_and_the_driver_that_the_engine_works() {
    let t = told();
    let (vote, working) = poll(
        vec![
            Fake::module("goal", work(2_000), &t),
            Fake::module("messages", TurnVote::Done, &t),
        ],
        false,
    )
    .await;
    assert_eq!(vote, work(2_000));
    assert!(working);
    assert_eq!(*t.lock().unwrap(), [("goal", false), ("messages", true)]);
}

#[tokio::test]
async fn b995_work_wins_over_a_wait_that_is_not_work_whichever_module_votes_first_and_the_shorter_time_holds()
 {
    for (first, second, kept_ms) in [
        (work(5_000), idle(1_000), 1_000),
        (idle(5_000), work(1_000), 1_000),
        (work(1_000), idle(5_000), 1_000),
        (idle(1_000), work(5_000), 1_000),
    ] {
        let t = told();
        let (vote, working) = poll(
            vec![
                Fake::module("a", first.clone(), &t),
                Fake::module("b", second.clone(), &t),
            ],
            false,
        )
        .await;
        assert_eq!(vote, work(kept_ms), "{first:?} then {second:?}");
        assert!(working, "{first:?} then {second:?}");
    }
}

#[tokio::test]
async fn b995_only_modules_asked_after_a_work_wait_are_told_that_the_engine_works() {
    let t = told();
    let (vote, working) = poll(
        vec![
            Fake::module("a", idle(1_000), &t),
            Fake::module("b", work(1_000), &t),
            Fake::module("c", TurnVote::Done, &t),
        ],
        false,
    )
    .await;
    assert_eq!(vote, work(1_000));
    assert!(working);
    assert_eq!(
        *t.lock().unwrap(),
        [("a", false), ("b", false), ("c", true)]
    );
}

#[tokio::test]
async fn b995_of_two_waits_that_are_not_work_the_shorter_is_kept_and_at_least_a_tick() {
    let t = told();
    let (vote, working) = poll(
        vec![
            Fake::module("a", idle(5_000), &t),
            Fake::module("b", idle(1_000), &t),
        ],
        false,
    )
    .await;
    assert_eq!(vote, idle(1_000));
    assert!(!working);
    let (vote, _) = poll(vec![Fake::module("a", idle(0), &t)], false).await;
    assert_eq!(vote, idle(10), "a wait of zero is at least a tick");
}

#[tokio::test]
async fn b995_a_prompt_replaces_a_wait_that_is_not_work_and_the_poll_does_not_say_that_the_engine_works()
 {
    let prompt = TurnVote::Prompt("a message of the user".into());
    for (first, second) in [(idle(1_000), prompt.clone()), (prompt.clone(), idle(1_000))] {
        let t = told();
        let (vote, working) = poll(
            vec![Fake::module("a", first, &t), Fake::module("b", second, &t)],
            false,
        )
        .await;
        assert_eq!(vote, prompt);
        assert!(
            !working,
            "a prompt that replaced a wait that is not work was heard as one to a busy engine"
        );
    }
}

#[tokio::test]
async fn b995_a_stop_beats_a_wait_that_is_not_work() {
    let stop = TurnVote::Stop {
        detail: "brake".into(),
    };
    let t = told();
    let (vote, working) = poll(
        vec![
            Fake::module("a", idle(1_000), &t),
            Fake::module("b", stop.clone(), &t),
        ],
        false,
    )
    .await;
    assert_eq!(vote, stop);
    assert!(!working);
}

#[tokio::test]
async fn b995_a_wait_that_is_not_work_at_the_seal_is_no_opinion() {
    let t = told();
    let (vote, _) = poll(
        vec![
            Fake::module("a", idle(1_000), &t),
            Fake::module("b", TurnVote::Done, &t),
        ],
        true,
    )
    .await;
    assert_eq!(vote, TurnVote::Done);
    assert_eq!(*t.lock().unwrap(), [("a", false), ("b", false)]);
}
