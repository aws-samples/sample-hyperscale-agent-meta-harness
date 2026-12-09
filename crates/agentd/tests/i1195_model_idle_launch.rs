//! Issue 1195, a whole run: the engine's environment of a direct run on the Cline profile carries `CLINE_MODEL_IDLE_TIMEOUT_MS`, the run's
//! silence limit less 120 s in milliseconds (780000 at the default 900 s, 480000 for `providerSilenceS` 600); a run on the fake engine
//! carries none; and a run that ends on the engine's own idle limit keeps the try's detail, which names that limit, in its summary.
//! This file uses only what agentd had before the change (the rig and the variable's name as text): on a tree without it these tests
//! build and fail on their assertions. The value itself and the detail of one try are in `i1195_model_idle_limit.rs`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use direct_support::{Direct, Opts};
use harness_protocol::direct::DirectOutcome;
use harness_protocol::runtime::TurnOutcome;
use std::time::Duration;

/// The engine's variable, as patch 0017 names it.
const VAR: &str = "CLINE_MODEL_IDLE_TIMEOUT_MS";

fn env_of(d: &Direct, name: &str) -> Option<String> {
    d.engine_probe()
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{name}=")))
        .map(str::to_string)
}

#[tokio::test(flavor = "multi_thread")]
async fn i1195_a_cline_run_with_no_silence_limit_gives_the_engine_780000() {
    let d = Direct::start(Opts::default()).await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert!(!d.engine_probe().is_empty(), "the engine wrote no probe");
    assert_eq!(env_of(&d, VAR).as_deref(), Some("780000"));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1195_a_cline_run_with_a_silence_limit_of_600_gives_the_engine_480000() {
    let d = Direct::start(Opts {
        provider_silence_s: Some(600),
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(env_of(&d, VAR).as_deref(), Some("480000"));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1195_a_fake_acp_run_gives_the_engine_no_such_variable() {
    let d = Direct::start(Opts {
        engine: "fake-acp",
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert!(!d.engine_probe().is_empty(), "the engine wrote no probe");
    assert_eq!(env_of(&d, VAR), None);
}

/// A whole run on the Cline profile whose every try ends on the engine's own idle limit: the summary's detail is the last try's, which
/// names the limit the launch carried.
#[tokio::test(flavor = "multi_thread")]
async fn i1195_a_run_that_ends_on_the_limit_keeps_the_detail_in_its_summary() {
    let d = Direct::start(Opts {
        scenario: "timeout_always",
        edit_cfg: Some(Box::new(|c| {
            c.direct.provider_retries = 1;
            c.direct.provider_retry_pause = Duration::from_millis(20);
        })),
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Failed, "{resp:?}");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedProviderError);
    let words =
        "the harness set this limit to 780 s for this run (its silence limit, 900 s, less 120 s)";
    let last = s.attempts.last().and_then(|a| a.detail.clone()).unwrap();
    assert!(last.contains(words), "{last}");
    assert_eq!(s.detail.as_deref(), Some(last.as_str()));
    assert!(
        last.ends_with("the files it changed stay in the work tree."),
        "{last}"
    );
}
