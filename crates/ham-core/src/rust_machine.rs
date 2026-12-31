//! Issue 637: Rust work gets a machine whose disk holds its build output. The rule and the words that run-session (it picks the machine),
//! control-api (the check of a start) and `ham` (the setting `run.rust_on_instances`, the run card and `ham runs`) share.

use crate::container_signals::{DEFAULT_WORD, Found, microvm_cargo_line, resolve};
use harness_protocol::api::v1::StartCheckResponse;
use harness_protocol::direct::{ComputeMode, ComputeOptions};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde::{Deserialize, Serialize};

/// The `kind` of the `run.waiting` event whose `text` says which machine a Rust run got and why.
pub const KIND: &str = "machine";

/// The entry of `compute.containerSignals` that switches the rule off for a run (`run.rust_on_instances = false`). It rides in the stored
/// request, so a retry, a resume and the next run of a series keep it. A stage of an earlier release reads it as a file name that nothing has.
pub const OFF_ENTRY: &str = "no-rust-on-instances";

/// What a Rust run on the microVM is warned of.
pub const WARNING: &str = "a Rust build may not fit on the microVM's session storage of about 1 GB, and a session whose disk fills can end without a record of its files";

/// Whether the rule decides: the request leaves the machine to the stage and does not switch the rule off.
pub fn applies(compute: Option<&ComputeOptions>) -> bool {
    compute.is_none_or(|c| {
        c.mode == ComputeMode::Auto && !c.container_signals.iter().flatten().any(|e| e == OFF_ENTRY)
    })
}

/// Whether a line of the request's test command runs `cargo`.
pub fn runs_cargo(test_command: Option<&str>) -> bool {
    test_command.and_then(microvm_cargo_line).is_some()
}

/// What the run's container signals find in the request's test command, which stands in for the repository's `.ham/test-command`: a signal that
/// reads that file reads the sent one too.
pub fn sent_container(
    compute: Option<&ComputeOptions>,
    test_command: Option<&str>,
) -> Option<Found> {
    let list = compute.and_then(|c| c.container_signals.as_deref());
    let signals = resolve(list).ok()?;
    let hit = signals.iter().find(|s| {
        s.matches_path(".ham/test-command")
            && test_command.is_some_and(|t| s.line_in(t.as_bytes()).is_some())
    })?;
    Some(hit.found("the test command"))
}

/// The container signals a start sends: `list`, with [`OFF_ENTRY`] behind it when the user's setting is off and no word names a machine.
pub fn signals_sent(
    list: Option<Vec<String>>,
    compute: Option<ComputeMode>,
    setting: Option<bool>,
) -> Option<Vec<String>> {
    if setting != Some(false) || compute.is_some_and(|m| m != ComputeMode::Auto) {
        return list;
    }
    let mut list = list.unwrap_or_else(|| vec![DEFAULT_WORD.to_string()]);
    list.push(OFF_ENTRY.to_string());
    Some(list)
}

/// `list` of the run a follow-up continues without [`OFF_ENTRY`]: a follow-up asks the user's setting of now, as a start does. `None` when the
/// entry stood behind the default list alone.
pub fn without_switch(list: Option<Vec<String>>) -> Option<Vec<String>> {
    let mut list = list?;
    let all = list.len();
    list.retain(|e| e != OFF_ENTRY);
    (list.len() == all || list != [DEFAULT_WORD]).then_some(list)
}

/// The sentence of the harness's event about the machine among the events of a run, on one line.
pub fn from_events<'a>(mut events: impl Iterator<Item = &'a Envelope>) -> Option<String> {
    events.find_map(|e| match &e.payload {
        Payload::Inline { value }
            if e.event_type == EventType::RunWaiting
                && e.authority == Authority::Harness
                && value["kind"] == KIND =>
        {
            value["text"].as_str().map(crate::sanitize::sanitize_line)
        }
        _ => None,
    })
}

/// The answer of `POST /v1/direct/runs/check` with the machine a start would get beside it, which an older client skips and an older stage
/// leaves out.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StartCheckAnswer {
    #[serde(flatten)]
    pub check: StartCheckResponse,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}
