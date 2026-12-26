//! Issue 1507: the end of a session is not the end of a run. A session that hands the run over (`slice.last` false and the end on its time
//! limit) asks no seal: admission stays open and what waits stays pending for the next session. Every other end seals as before, and so does
//! a session that looked like a hand-over and whose end became another one before turn-complete (a refused upload).
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::acp::Watched;
use agentd::direct::classify::{Classified, PromptDone, RawEnd, classify, stopped_by_module};
use agentd::direct::hooks::{
    DirectHook, Event, Finalize, FirstPromptAsk, HookEnv, PromptReplied, PromptSent, SessionEnd,
    SessionEnded, SessionStarted, Shutdown, TurnEnd, TurnVote,
};
use agentd::direct::messages::{
    FailReason, MemoryStore, Message, MessagesHook, Mode, Op, RejectReason, Settings, State, Wiring,
};
use agentd::events::{EventRecorder, TurnControls};
use agentd::logging::MemoryLog;
use direct_messages_world::{World, pid_dir, quick};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::api::internal::TurnCompleteRequest;
use harness_protocol::direct::DirectSlice;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

fn slice(last: bool) -> Option<DirectSlice> {
    Some(serde_json::from_value(json!({"last": last})).unwrap())
}

fn raw(watched: Watched<Result<PromptDone, agentd::acp::AcpError>>) -> RawEnd {
    RawEnd {
        watched,
        cancel_sent: false,
        message: "I made the change.".into(),
        setup_error: None,
    }
}

fn timed_out() -> Classified {
    classify(&raw(Watched::TimedOut))
}

fn done_raw() -> RawEnd {
    raw(Watched::Done(Ok(PromptDone {
        stop_reason: "end_turn".into(),
        usage: None,
    })))
}

struct Rig {
    env: HookEnv,
    hook: Arc<MessagesHook>,
    store: Arc<MemoryStore>,
    cancel: watch::Sender<bool>,
}

impl Rig {
    async fn new(member: Option<DirectSlice>) -> Rig {
        Self::with_rounds(member, None).await
    }

    /// [`Rig::new`] with the observer's log of the engine's own runs.
    async fn with_rounds(member: Option<DirectSlice>, rounds: Option<PathBuf>) -> Rig {
        let mut d = Direct::start(Opts::default()).await;
        d.req.slice = member;
        let rec = EventRecorder::new(RUN, "direct");
        let (controls, _) = TurnControls::new();
        let env = HookEnv::new(&d.app, &d.req, &rec, &controls);
        let store = MemoryStore::new();
        let hook = MessagesHook::new(store.clone(), Settings::for_tests());
        let (cancel, rx) = watch::channel(false);
        let mut wiring = Wiring::new(env.ctl.clone(), rx, MemoryLog::new())
            .with_events(rec)
            .with_session_can_follow(env.session_can_follow);
        wiring.rounds = rounds;
        hook.bind(wiring);
        hook.on_event(&Event::SessionStarted(SessionStarted {
            session_id: "s1",
            number: 1,
            response: &json!({}),
            cwd: "/w",
            trigger: None,
        }));
        hook.flush().await;
        Rig {
            env,
            hook,
            store,
            cancel,
        }
    }

    /// A message the user sent, handed out to the module.
    fn waits(&self, id: &str) {
        self.store
            .accept(Message {
                id: id.into(),
                text: format!("text of {id}"),
                mode: Mode::Next,
                epoch: "s1".into(),
                seq: 0,
            })
            .unwrap();
        self.hook.offer(self.store.handout());
    }

    async fn shutdown(&self, classified: &Classified) {
        let end = Shutdown {
            env: &self.env,
            classified,
        };
        self.hook.on_shutdown(&end).await;
    }

    /// The driver's word that its engine session is over: no prompt goes out after it.
    fn driver_ended(&self) {
        self.hook.on_event(&Event::SessionEnded(SessionEnded {
            session_id: "s1",
            number: 1,
            why: SessionEnd::RunEnded,
        }));
    }

    async fn finalize(&self, classified: &Classified) {
        let mut complete: TurnCompleteRequest = serde_json::from_value(json!({
            "summary": "m", "runId": RUN, "agentId": "direct", "turn": 1,
            "finishReason": "stopped_timeout", "outcome": "timed_out"
        }))
        .unwrap();
        self.hook
            .on_finalize(Finalize {
                env: &self.env,
                classified,
                complete: &mut complete,
            })
            .await;
    }

    fn seals(&self) -> Vec<String> {
        let calls = self.store.calls();
        calls
            .into_iter()
            .filter(|c| c.starts_with("seal "))
            .collect()
    }

    fn notices(&self) -> Vec<String> {
        let events = self.env.rec.drain();
        events
            .into_iter()
            .map(|e| serde_json::to_string(&e.payload).unwrap())
            .filter(|p| p.contains("message-not-"))
            .collect()
    }
}

#[tokio::test]
async fn i1507_a_session_that_hands_over_seals_nothing_and_what_waits_stays_pending() {
    let r = Rig::new(slice(false)).await;
    r.waits("m1");
    r.shutdown(&timed_out()).await;
    assert_eq!(r.store.state("m1"), Some(State::Pending));
    // The commit, the upload and the report take minutes: a message sent meanwhile waits too.
    r.waits("m2");
    r.finalize(&timed_out()).await;
    assert_eq!(r.store.state("m1"), Some(State::Pending));
    assert_eq!(r.store.state("m2"), Some(State::Pending));
    assert!(r.store.admission_open());
    assert!(r.seals().is_empty(), "{:?}", r.seals());
    assert!(
        r.notices().is_empty(),
        "nothing was refused, so nothing is told"
    );
}

#[tokio::test]
async fn i1507_an_end_that_is_no_hand_over_any_more_at_turn_complete_seals_the_run() {
    let r = Rig::new(slice(false)).await;
    r.waits("m1");
    r.shutdown(&timed_out()).await;
    assert!(r.store.admission_open(), "it looked like a hand-over");
    r.finalize(&stopped_by_module("the upload was refused"))
        .await;
    assert!(!r.store.admission_open());
    let sealed = State::Rejected(RejectReason::RunSealed);
    assert_eq!(r.store.state("m1"), Some(sealed));
    assert_eq!(r.notices().len(), 1, "the user is told");
}

/// What stays: every end of a run seals it, once.
#[tokio::test]
async fn i1507_every_end_that_is_no_hand_over_seals_as_before() {
    for (what, member, classified, cancelled) in [
        ("the last session", slice(true), timed_out(), false),
        ("a run of one session", None, timed_out(), false),
        ("done", slice(false), classify(&done_raw()), false),
        (
            "a brake",
            slice(false),
            stopped_by_module("no progress"),
            false,
        ),
        ("the user's cancel", slice(false), timed_out(), true),
    ] {
        let r = Rig::new(member).await;
        r.cancel.send_replace(cancelled);
        r.shutdown(&classified).await;
        r.finalize(&classified).await;
        assert_eq!(r.seals(), ["seal s1 terminal"], "{what}");
        assert!(!r.store.admission_open(), "{what}");
    }
}

/// A message that was claimed and never went out keeps its end (failed, never sent again); the reason says the session changed, because
/// the run did not end.
#[tokio::test]
async fn i1507_a_claimed_message_that_never_went_out_says_the_session_changed_not_that_the_run_ended()
 {
    for (member, why) in [
        (slice(false), FailReason::SessionChanged),
        (slice(true), FailReason::NotSent),
    ] {
        let r = Rig::new(member).await;
        r.waits("m1");
        assert!(matches!(ask(&r, 10_000, false).await, TurnVote::Prompt(_)));
        assert_eq!(r.store.state("m1"), Some(State::Dispatching));
        r.shutdown(&timed_out()).await;
        assert_eq!(r.store.state("m1"), Some(State::Failed(why)));
    }
}

async fn ask(r: &Rig, left: u64, before_round: bool) -> TurnVote {
    let raw = done_raw();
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
        time_left: Duration::from_secs(left),
        tool_calls: 2,
    };
    if before_round {
        r.hook.on_seal_before_round(&end).await
    } else {
        r.hook.on_turn_end(&end).await
    }
}

/// The engine ended its turn with less than the 300 s a message turn needs in the last session. While another session can follow, the
/// message goes out all the same: its turn may reach the session's time limit, which hands the run over. Before this rule the run ended
/// with hours of its time left and the message was rejected.
#[tokio::test]
async fn i1507_the_last_minutes_of_a_session_reject_no_message_while_another_session_can_follow() {
    for before_round in [false, true] {
        let r = Rig::new(slice(false)).await;
        r.waits("m1");
        let vote = ask(&r, 120, before_round).await;
        assert_eq!(
            vote,
            TurnVote::Prompt("text of m1".into()),
            "{before_round}"
        );
        assert!(r.store.admission_open());
        // What stays: in the run's last session the message comes too late and the seal closes the run.
        let r = Rig::new(slice(true)).await;
        r.waits("m1");
        assert_eq!(ask(&r, 120, before_round).await, TurnVote::Done);
        assert_eq!(r.store.admission_open(), !before_round);
    }
}

/// A message the engine took behind a round of its own and did not read when the session handed over: the run did not end, and the next
/// session is told the message, so the notice says so.
#[tokio::test]
async fn i1507_the_notice_of_an_unread_message_at_a_hand_over_says_the_session_ended() {
    for (member, words) in [
        (slice(false), "the session ended"),
        (slice(true), "the run ended"),
    ] {
        let r = Rig::new(member).await;
        r.waits("m1");
        let raw = done_raw();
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
        assert!(matches!(
            r.hook.on_turn_end(&end).await,
            TurnVote::Prompt(_)
        ));
        r.hook.on_event(&Event::PromptSent(PromptSent {
            no: 2,
            session_id: "s1",
            text: "text of m1",
            origin: None,
        }));
        r.hook.on_event(&Event::PromptReplied(PromptReplied {
            no: 2,
            session_id: "s1",
            stop_reason: Some("end_turn"),
            usage: None,
            error: None,
        }));
        r.shutdown(&timed_out()).await;
        let told = r.notices();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains(words), "{told:?}");
    }
}

/// The whole session with the real driver and the fake engine: it works until its time limit while a message waits.
#[tokio::test(flavor = "multi_thread")]
async fn i1507_a_whole_session_that_reaches_its_time_limit_leaves_the_message_to_the_next_one() {
    let mut d = Direct::start(Opts {
        scenario: "end_turn_done",
        engine_env: vec![("FAKE_ACP_HOLD_PROMPTS", "1".into())],
        timeout_s: 15,
        ..Opts::default()
    })
    .await;
    d.req.slice = slice(false);
    let w = World::around(d, MemoryStore::new(), quick(), &pid_dir());
    let run = w.run();
    w.pump();
    w.send("m1", "also handle b = 0", Mode::Next).await;
    run.await.unwrap();
    assert_eq!(w.d.aws.complete()[0].handoff, Some(true), "TRIGGER PRESENT");
    assert_eq!(w.store.state("m1"), Some(State::Pending));
    assert!(w.store.admission_open());
}

/// A claim ended without an answer and the control plane never applied it, so the worker holds nothing. The close asks what it holds, and
/// that question claims the next pending message: at a hand-over the claim goes back, and the message waits for the next session.
#[tokio::test]
async fn i1507_the_close_of_a_hand_over_gives_back_a_waiting_message_its_own_question_claimed() {
    let r = Rig::new(slice(false)).await;
    r.waits("m1");
    r.store.fail(Op::Claim, Settings::for_tests().retries);
    assert_eq!(ask(&r, 10_000, false).await, TurnVote::Done);
    assert_eq!(r.store.state("m1"), Some(State::Pending), "TRIGGER PRESENT");
    r.shutdown(&timed_out()).await;
    assert_eq!(r.store.state("m1"), Some(State::Pending));
    assert!(r.store.admission_open());
}

/// What stays: a claim the control plane did apply, with its answer lost, was on its way. It ends failed and is never sent again.
#[tokio::test]
async fn i1507_the_close_of_a_hand_over_fails_a_message_whose_claim_was_applied() {
    let r = Rig::new(slice(false)).await;
    r.waits("m1");
    r.store
        .lose_response(Op::Claim, Settings::for_tests().retries);
    assert_eq!(ask(&r, 10_000, false).await, TurnVote::Done);
    assert_eq!(
        r.store.state("m1"),
        Some(State::Dispatching),
        "TRIGGER PRESENT"
    );
    r.shutdown(&timed_out()).await;
    let failed = State::Failed(FailReason::SessionChanged);
    assert_eq!(r.store.state("m1"), Some(failed));
}

/// Giving that claim back fails once: it is owed and tried again before the session ends, so the message still waits for the next one.
#[tokio::test]
async fn i1507_the_close_of_a_hand_over_tries_a_failed_give_back_again() {
    let r = Rig::new(slice(false)).await;
    r.waits("m1");
    r.store.fail(Op::Claim, Settings::for_tests().retries);
    assert_eq!(ask(&r, 10_000, false).await, TurnVote::Done);
    r.store.fail(Op::Release, 1);
    r.shutdown(&timed_out()).await;
    assert_eq!(r.store.state("m1"), Some(State::Pending));
    assert!(r.store.admission_open());
}

/// The engine took the message behind its own round, and the observer's log, which can be read, names no run that carried it: the engine
/// provably did not read it. At a hand-over its record says so, so the next session is told it as unconfirmed, and the user reads that the
/// session ended, not the run.
#[tokio::test]
async fn i1507_a_message_the_engine_provably_did_not_read_is_recorded_so_at_a_hand_over() {
    let rounds = common::scratch("i1507-rounds").join("rounds.jsonl");
    std::fs::write(
        &rounds,
        "{\"ev\":\"start\",\"n\":1,\"t\":1790000000000,\"runId\":\"run-1\"}\n",
    )
    .unwrap();
    let r = Rig::with_rounds(slice(false), Some(rounds)).await;
    r.waits("m1");
    let raw = done_raw();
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
    assert!(matches!(
        r.hook.on_turn_end(&end).await,
        TurnVote::Prompt(_)
    ));
    r.hook.on_event(&Event::PromptSent(PromptSent {
        no: 2,
        session_id: "s1",
        text: "text of m1",
        origin: None,
    }));
    r.hook.on_event(&Event::PromptReplied(PromptReplied {
        no: 2,
        session_id: "s1",
        stop_reason: Some("end_turn"),
        usage: None,
        error: None,
    }));
    r.shutdown(&timed_out()).await;
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 2 }));
    assert!(r.store.not_read("m1"), "{:?}", r.store.calls());
    let told = r.notices();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("not read; the session ended"), "{told:?}");
    assert!(!told[0].contains("may not"), "{told:?}");
}

/// The driver said that its session is over, so what the module still holds never went to the engine. At a hand-over it goes back, whether
/// it was voted or its claim's answer was lost; at the end of a run it ends failed as before.
#[tokio::test]
async fn i1507_a_claimed_message_that_never_went_out_is_given_back_at_a_hand_over() {
    for lost_answer in [false, true] {
        for (member, state) in [
            (slice(false), State::Pending),
            (slice(true), State::Failed(FailReason::NotSent)),
        ] {
            let r = Rig::new(member).await;
            r.waits("m1");
            if lost_answer {
                r.store
                    .lose_response(Op::Claim, Settings::for_tests().retries);
            }
            let vote = ask(&r, 10_000, false).await;
            assert_eq!(vote == TurnVote::Done, lost_answer);
            assert_eq!(r.store.state("m1"), Some(State::Dispatching));
            r.driver_ended();
            r.shutdown(&timed_out()).await;
            assert_eq!(
                r.store.state("m1"),
                Some(state),
                "answer lost {lost_answer}"
            );
        }
    }
}

/// The question before a later session's first prompt is cut off (the session's limit) after it claimed what waits: the module still knows
/// that it may hold messages, and the hand-over gives them back.
#[tokio::test]
async fn i1507_a_first_prompt_that_is_cut_off_leaves_no_claimed_message_behind() {
    let r = Rig::new(slice(false)).await;
    for (seq, id) in [(1, "m1"), (2, "m2")] {
        r.store
            .accept(Message {
                id: id.into(),
                text: "a".repeat(200 * 1024),
                mode: Mode::Next,
                epoch: "s1".into(),
                seq,
            })
            .unwrap();
    }
    r.store.delay(Op::Release, Duration::from_millis(1_500));
    let ask = FirstPromptAsk {
        prompt: "the task",
        time_left: Duration::from_secs(10_000),
    };
    let asked = tokio::time::timeout(Duration::from_millis(300), r.hook.on_first_prompt(&ask));
    assert!(asked.await.is_err(), "TRIGGER PRESENT: it was cut off");
    assert_eq!(r.store.state("m1"), Some(State::Dispatching));
    r.store.delay(Op::Release, Duration::ZERO);
    r.driver_ended();
    r.shutdown(&timed_out()).await;
    for id in ["m1", "m2"] {
        assert_eq!(r.store.state(id), Some(State::Pending), "{id}");
    }
}
