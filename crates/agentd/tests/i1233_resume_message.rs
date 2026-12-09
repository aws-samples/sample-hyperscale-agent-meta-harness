//! Issue 1233: a `--next` message that waits while the run is in a retry chain after a provider failure goes out with the next resume of
//! that chain, not after the whole chain. The fake engine of `direct_messages_world` (`FAKE_ACP_CLINE=1`) answers the task with the
//! provider's 503 once; the retry pause is long enough that the message is handed to the module before the resume is due.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::messages::{MemoryStore, Mode, State};
use agentd::direct::retry::RESUME_PROMPT;
use direct_messages_world::*;
use direct_support::{Direct, Opts};
use harness_protocol::direct::{DirectAttemptKind, DirectOutcome};
use std::time::Duration;

/// The pause before the resume: many hand-outs of the pump (every 100 ms) fit in it.
const PAUSE: Duration = Duration::from_millis(1500);

async fn world(prompt: &str) -> World {
    let d = Direct::start(Opts {
        prompt: prompt.to_string(),
        engine_env: env(&[]),
        edit_cfg: Some(Box::new(|c: &mut agentd::config::Config| {
            c.direct.provider_retries = 3;
            c.direct.engine_stop_resumes = 1;
            c.direct.provider_retry_pause = PAUSE;
            c.direct.input_margin = Duration::ZERO;
            c.direct.input_min_window = Duration::from_secs(1);
        })),
        timeout_s: 120,
        ..Opts::default()
    })
    .await;
    World::around(d, MemoryStore::new(), quick(), &pid_dir())
}

/// The engine answered the task with the 503 and no second prompt is open yet: the ladder waits for its resume.
fn in_the_wait(w: &World) -> bool {
    w.log().lines().any(|l| l.contains("error=503")) && w.count("prompt-open") == 1
}

const MESSAGE: &str = r#"Coordinator note: use the second fixture @fake{"say": "AFTER-OUTAGE", "write": {"path": "outage.txt", "text": "x"}}"#;

#[tokio::test(flavor = "multi_thread")]
async fn i1233_a_next_message_queued_when_a_resume_is_due_goes_out_with_that_resume() {
    let w = world(&directive(r#"{"fail_times": 1, "work_ms": 100}"#)).await;
    let run = w.run();
    w.pump();
    w.until("the 503 of the task", 20, in_the_wait).await;
    w.send("m1", MESSAGE, Mode::Next).await;
    // TRIGGER PRESENT: the message is accepted while the ladder waits, and three hand-outs later the resume is still not due: the
    // module holds the message in its queue before the resume goes out.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        in_the_wait(&w),
        "the resume went out before the message was handed out; the test proves nothing:\n{}",
        w.log()
    );
    assert_eq!(w.store.state("m1"), Some(State::Pending));
    let resp = run.await.unwrap();
    w.assert_serial();
    let got = w.d.prompts_received();
    assert_eq!(
        got,
        [
            directive(r#"{"fail_times": 1, "work_ms": 100}"#),
            format!("{RESUME_PROMPT}\n\n{MESSAGE}"),
        ],
        "the resume carries the message: {resp:?}"
    );
    assert_eq!(
        w.store.state("m1"),
        Some(State::Delivered { turn: 2 }),
        "the store says delivered in the turn of the resume: {:?}",
        w.store.calls()
    );
    let s = w.d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{}", s.label);
    assert_eq!(s.attempts.len(), 2, "{:?}", s.attempts);
    assert_eq!(s.attempts[1].kind, DirectAttemptKind::Resume);
    assert!(w.d.worktree().join("outage.txt").exists());
}

/// Without a message the resume is the fixed sentence, as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_resume_with_no_message_waiting_stays_the_fixed_sentence() {
    let w = world(&directive(r#"{"fail_times": 1, "work_ms": 100}"#)).await;
    let run = w.run();
    w.pump();
    run.await.unwrap();
    w.assert_serial();
    let got = w.d.prompts_received();
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[1], RESUME_PROMPT);
    assert!(w.store.calls().iter().all(|c| !c.starts_with("claim")));
}
