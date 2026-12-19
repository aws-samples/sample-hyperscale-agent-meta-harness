//! Issue 616: a run whose stored request names `commandWindowS` (protocol 1.90.0) never starts on a worker of 1.89.0, which does not read the
//! member: `start-session` refuses the start with `refuse_unread_request` (issue 1247, design (b)), and off a `v<N>` pin the run waits
//! (`Unavailable`, which the run machine retries) until the stage serves a worker that reads it; it never runs with the stage's window in
//! place of the user's. A 0 is a member like any other value, so it waits the same way and never falls through to the stage's variable.
#![allow(clippy::unwrap_used)]

use run_session::error::RunSessionError;
use run_session::start_session::refuse_unread_request;
use serde_json::{Value, json};

fn stored(window: u32) -> Value {
    json!({
        "prompt": "Run the slow suite and fix what fails",
        "target": {"mode": "s3-only"},
        "model": "global.anthropic.claude-sonnet-5-5",
        "commandWindowS": window
    })
}

#[test]
fn i616_a_request_with_a_command_window_waits_for_a_worker_that_reads_it() {
    for window in [0u32, 600, 86_400] {
        let e = refuse_unread_request("run-616", &stored(window), Some("1.89.0"), false)
            .expect_err("a worker of 1.89.0 does not read commandWindowS");
        match e {
            RunSessionError::Unavailable(why) => {
                assert!(why.contains("commandWindowS"), "{window}: {why}");
                assert!(why.contains("the run waits"), "{window}: {why}");
            }
            other => panic!("{window}: the run must wait, not {other:?}"),
        }
        assert!(
            refuse_unread_request("run-616", &stored(window), Some("1.90.0"), false).is_ok(),
            "{window}: a worker of 1.90.0 reads it"
        );
    }
}

#[test]
fn i616_on_a_pin_the_unread_window_is_refused_and_the_run_does_not_wait() {
    let e = refuse_unread_request("run-616", &stored(600), Some("1.89.0"), true).unwrap_err();
    assert!(matches!(e, RunSessionError::Invalid(_)), "{e:?}");
}
