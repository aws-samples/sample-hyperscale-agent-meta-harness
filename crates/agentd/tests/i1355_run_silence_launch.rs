//! Issue 1355, a whole run: a run may set its own silence limit. The start request names `providerSilenceS` (protocol 1.88.0, the user's
//! `run.silence_minutes` or `--silence-minutes`), control-api stores it with the request, and run-session writes the same number into the
//! invocation of every session over the stage's `HAMH_PROVIDER_SILENCE_S`. The worker parses the stored request with its strict type, so
//! a worker that predates the member refuses the run before the engine starts; this one launches Cline with the request limit, the
//! silence limit less 120 s: 3,600 s give `CLINE_MODEL_IDLE_TIMEOUT_MS` 3480000. This file uses only what agentd had before the change
//! (the rig and the variable's name as text): on a tree without the member these tests build and fail on their assertions.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use direct_support::{Direct, Opts};
use harness_protocol::runtime::TurnOutcome;

/// The engine's variable, as patch 0017 names it.
const VAR: &str = "CLINE_MODEL_IDLE_TIMEOUT_MS";

fn env_of(d: &Direct, name: &str) -> Option<String> {
    d.engine_probe()
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{name}=")))
        .map(str::to_string)
}

#[tokio::test(flavor = "multi_thread")]
async fn i1355_a_stored_silence_limit_of_3600_launches_cline_with_3480000() {
    let d = Direct::start(Opts {
        provider_silence_s: Some(3_600),
        request_extra: Some(serde_json::json!({"providerSilenceS": 3_600})),
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "the worker takes a stored request that names providerSilenceS: {resp:?}"
    );
    assert!(!d.engine_probe().is_empty(), "the engine wrote no probe");
    assert_eq!(env_of(&d, VAR).as_deref(), Some("3480000"));
}
