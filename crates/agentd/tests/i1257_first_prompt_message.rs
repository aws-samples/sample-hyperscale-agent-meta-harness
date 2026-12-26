//! Issue 1257: a `--next` message the user sent to a run the stage holds (before its first session) waited for the end of the first
//! turn, so the coding agent started on the task without the correction. The run's first prompt now carries the message that is pending
//! when it goes out: after the task, under a line that says the user sent it before the run started, in a fence its text cannot close. Its
//! acknowledgement makes it delivered in turn 1. A second message goes out at the first turn end, as before; with no message the first
//! prompt is byte for byte what it was. Issue 1507: the first prompt of a later machine carries what waits too.
//!
//! The fake engine of `direct_messages_world` (`FAKE_ACP_CLINE=1`) and the real message module on its server model. A message written
//! before the first session has no session (`epoch` empty); the server's first session report gives it to that session, as the message
//! ledger does. No hand-out of the pump reaches the module before the first prompt goes out: the claim without an id finds the message.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::messages::earlier;
use agentd::direct::messages::{MemoryStore, Message, Mode, State};
use direct_messages_world::*;
use direct_support::{BUCKET, CfgEdit, Direct, Opts, RUN};
use harness_protocol::direct::{
    DirectOutcome, DirectSlice, s3 as keys, validate_direct_invocation,
};
use harness_protocol::runtime::{RepoSource, TurnOutcome};
use std::sync::Arc;

/// The line before the user's words in the first prompt.
const HEAD: &str = "The user sent this message to the run before it started. It is the user's own words, like the task. It stands \
between two lines of backticks; what stands between them is that one message.";

/// A correction with a run of three backticks: the fence around it is four long.
const FIRST: &str =
    "Delete the stale fixture first: ```rm fixtures/old.json``` and then run the goal check.";
const SECOND: &str = "Also keep the red record of the failing test.";

/// A message accepted before any session of the run: it names no session.
fn before_the_session(store: &Arc<MemoryStore>, id: &str, text: &str) {
    store
        .accept(Message {
            id: id.into(),
            text: text.into(),
            mode: Mode::Next,
            epoch: String::new(),
            seq: 0,
        })
        .unwrap();
}

pub(crate) fn task() -> String {
    directive(r#"{"work_ms": 100}"#)
}

/// The first prompt that carries `text`.
fn carrying(text: &str) -> String {
    format!("{}\n\n{HEAD}\n````text\n{text}\n````", task())
}

#[tokio::test(flavor = "multi_thread")]
async fn i1257_a_message_written_before_the_first_session_goes_out_inside_the_first_prompt() {
    let w = World::start(&task(), &[], quick(), &pid_dir()).await;
    before_the_session(&w.store, "m1", FIRST);
    let run = w.run();
    w.pump();
    let resp = run.await.unwrap();
    w.assert_serial();
    let got = w.d.prompts_received();
    assert_eq!(got, [carrying(FIRST)], "{resp:?}\n{:?}", w.store.calls());
    assert_eq!(
        w.store.state("m1"),
        Some(State::Delivered { turn: 1 }),
        "delivered in the turn of the first prompt: {:?}",
        w.store.calls()
    );
    // The delivery joins the record of the run, as every delivered message does.
    let kept = earlier::read_local(&w.d.agent_data());
    assert!(kept.messages.iter().any(|m| m.text == FIRST), "{kept:?}");
    assert_eq!(w.d.summary().outcome, DirectOutcome::ReportedDone);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1257_a_second_message_goes_out_at_the_first_turn_end_not_in_the_first_prompt() {
    let w = World::start(&task(), &[], quick(), &pid_dir()).await;
    before_the_session(&w.store, "m1", FIRST);
    before_the_session(&w.store, "m2", SECOND);
    let run = w.run();
    w.pump();
    run.await.unwrap();
    w.assert_serial();
    let got = w.d.prompts_received();
    assert_eq!(
        got,
        [carrying(FIRST), SECOND.to_string()],
        "{:?}",
        w.store.calls()
    );
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 1 }));
    assert_eq!(w.store.state("m2"), Some(State::Delivered { turn: 2 }));
}

/// A guard of the base: with no message the first prompt is the task, byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn i1257_with_no_message_the_first_prompt_is_the_task_byte_for_byte() {
    let w = World::start(&task(), &[], quick(), &pid_dir()).await;
    let run = w.run();
    w.pump();
    run.await.unwrap();
    assert_eq!(w.d.prompts_received(), [task()]);
    assert!(w.store.states().is_empty());
}

/// Runs a first slice to its end and returns the bundle, its head and the run's base, for the machine of turn 2.
async fn first_slice() -> (Vec<u8>, String, String) {
    let d1 = Direct::start(Opts::default()).await;
    let (_, resp) = d1.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d1.summary();
    let head = s.git.head_sha.clone().unwrap();
    let base = s.git.base_sha.clone().unwrap();
    let bundle = d1.aws.get(&keys::bundle_key(RUN)).unwrap();
    (bundle, head, base)
}

/// The machine of turn 2 of the run whose first slice ended, with `prompt` as the run's task.
async fn second_machine(prompt: String) -> Direct {
    second_machine_with(prompt, cfg()).await
}

pub(crate) async fn second_machine_with(prompt: String, edit_cfg: Option<CfgEdit>) -> Direct {
    let (bundle, head, base) = first_slice().await;
    let mut d2 = Direct::start(Opts {
        prompt,
        engine_env: env(&[]),
        edit_cfg,
        timeout_s: 120,
        ..Opts::default()
    })
    .await;
    d2.aws.put(&keys::bundle_key_t(RUN, 1), bundle);
    d2.req.turn = 2;
    d2.req.runtime_session_id = format!("{RUN}-direct-g00000002");
    d2.req.repo = RepoSource::S3Bundle {
        uri: keys::uri(BUCKET, &keys::bundle_key_t(RUN, 1)),
    };
    d2.req.slice = Some(DirectSlice {
        last: true,
        base_sha: Some(base),
        restore_head: Some(head),
        sessions_before: Some(1),
        brief: Some("The first slice wrote work.txt.".to_string()),
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: false,
    });
    validate_direct_invocation(&d2.req).unwrap();
    d2
}

#[tokio::test(flavor = "multi_thread")]
async fn i1507_the_first_prompt_of_a_later_machine_carries_a_message_that_waits() {
    let d2 = second_machine(task()).await;
    let store = MemoryStore::new();
    // A message that is pending when this machine's first prompt goes out.
    before_the_session(&store, "m1", SECOND);
    let w = World::around(d2, store, quick(), &pid_dir());
    let run = w.run();
    w.pump();
    run.await.unwrap();
    let got = w.d.prompts_received();
    assert_eq!(got.len(), 1, "{got:#?}");
    assert!(got[0].contains(SECOND), "{}", got[0]);
    assert!(got[0].contains("before this session started"), "{}", got[0]);
    assert!(!got[0].contains(HEAD), "the run started long ago");
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 1 }));
    // The message joins the record of the run, for a session that follows this one.
    let kept = earlier::read_local(&w.d.agent_data());
    assert!(kept.messages.iter().any(|m| m.text == SECOND), "{kept:?}");
}

/// Two messages too long for one prompt: the first prompt carries the first, and the second, sent as `now`, interrupts that prompt once it
/// is open, although the task works for 20 seconds.
#[tokio::test(flavor = "multi_thread")]
async fn i1507_a_now_message_the_later_first_prompt_cannot_carry_interrupts_it() {
    let d2 = second_machine(directive(r#"{"work_ms": 20000}"#)).await;
    let store = MemoryStore::new();
    let (first, stop) = ("a".repeat(200 * 1024), "b".repeat(200 * 1024));
    for (id, text, mode, seq) in [("m1", &first, Mode::Next, 1), ("m2", &stop, Mode::Now, 2)] {
        store
            .accept(Message {
                id: id.into(),
                text: text.clone(),
                mode,
                epoch: String::new(),
                seq,
            })
            .unwrap();
    }
    let w = World::around(d2, store, quick(), &pid_dir());
    let run = w.run();
    w.pump();
    run.await.unwrap();
    w.assert_serial();
    let got = w.d.prompts_received();
    assert!(got[0].contains(&first), "the first prompt carries m1");
    assert!(!got[0].contains(&stop), "and not m2");
    assert!(got[1] == stop, "m2 is the next prompt");
    assert_eq!(got.len(), 2);
    assert_eq!(w.hook.stats().interrupts, 1);
    assert_eq!(w.store.state("m2"), Some(State::Delivered { turn: 2 }));
}

/// The start of the module tells it that a session can follow: with less than the 300 s a message turn needs left, the message goes out all
/// the same and is not refused. It fails when that wiring is removed from the module's `on_startup`.
#[tokio::test(flavor = "multi_thread")]
async fn i1507_the_start_of_the_module_says_that_a_session_can_follow() {
    let mut d = Direct::start(Opts {
        prompt: directive(r#"{"work_ms": 1500}"#),
        engine_env: env(&[]),
        edit_cfg: cfg(),
        timeout_s: 120,
        ..Opts::default()
    })
    .await;
    d.req.slice = Some(serde_json::from_value(serde_json::json!({"last": false})).unwrap());
    // The product's 300 s, which the test settings of the other cases set to nothing.
    let settings = agentd::direct::messages::Settings::for_tests();
    let w = World::around(d, MemoryStore::new(), settings, &pid_dir());
    let run = w.run();
    w.pump();
    w.until("the first prompt is open", 60, |w| {
        w.log().contains("prompt-open")
    })
    .await;
    w.send("m1", SECOND, Mode::Next).await;
    run.await.unwrap();
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 2 }));
}

/// More messages wait than one claim takes, and their hand-out comes while the module waits for the model switch of those it claimed: the
/// first prompt carries all of them, in the order sent.
#[tokio::test(flavor = "multi_thread")]
async fn i1507_the_first_prompt_of_a_later_machine_carries_more_than_one_claim_takes() {
    let slow: CfgEdit = Box::new(|c| {
        c.direct.events_every = std::time::Duration::from_millis(1_000);
    });
    let d2 = second_machine_with(task(), Some(slow)).await;
    let store = MemoryStore::new();
    let texts: Vec<String> = (1..=5).map(|n| format!("waiting words {n}.")).collect();
    for (n, text) in (1..).zip(&texts) {
        store
            .accept(Message {
                id: format!("m{n}"),
                text: text.clone(),
                mode: Mode::Next,
                epoch: String::new(),
                seq: n,
            })
            .unwrap();
    }
    let w = World::around(d2, store, quick(), &pid_dir());
    let run = w.run();
    w.pump();
    run.await.unwrap();
    let got = w.d.prompts_received();
    assert_eq!(got.len(), 1, "{got:#?}");
    let at: Vec<Option<usize>> = texts.iter().map(|t| got[0].find(t)).collect();
    assert!(at.iter().all(Option::is_some) && at.is_sorted(), "{at:?}");
}
