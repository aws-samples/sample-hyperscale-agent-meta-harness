//! Issue 1245 (protocol 1.82.0): one watch per session of a coordinator.
//!
//! A start request may name a session ([`crate::api::v1::StartDirectRunRequest::watch_session`], `ham ... --session <name>`). The Run item
//! keeps the name and the transition ids a reader acknowledged ([`crate::store::RunItem::watch_session`] and
//! [`crate::store::RunItem::watch_acks`]), and every summary of the run carries both, so a watch that starts later, or a reader that was
//! away, reads from the stage which runs belong to the session and which of their transitions nobody acknowledged.
//! `POST /v1/runs/{runId}/watch/ack` ([`WatchAckRequest`], [`WatchAckResponse`]) records one acknowledgment.
//!
//! [`check_watch_session`] is the one check of a name, which `ham` and control-api both call. The name is a label of the reader's own: it
//! is never an S3 key, a branch, a zip name or a process argument.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The most characters of a session name.
pub const MAX_WATCH_SESSION_CHARS: usize = 64;
/// The most transition ids one run keeps as acknowledged.
pub const MAX_WATCH_ACKS: usize = 256;
/// The rule of a session name, in one sentence: the text of every refusal of a name.
pub const WATCH_SESSION_RULE: &str = "a session name is 1 to 64 characters of lower-case letters, digits, '.', '_' and '-', starting with a letter or a digit";

/// Whether `name` is a session name: 1 to [`MAX_WATCH_SESSION_CHARS`] characters of `a-z`, `0-9`, `.`, `_` and `-`, the first a letter or a
/// digit. `Err` holds [`WATCH_SESSION_RULE`].
pub fn check_watch_session(name: &str) -> Result<(), &'static str> {
    let b = name.as_bytes();
    let allowed =
        |c: &u8| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-');
    let first_ok = b
        .first()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    if first_ok && b.len() <= MAX_WATCH_SESSION_CHARS && b.iter().all(allowed) {
        Ok(())
    } else {
        Err(WATCH_SESSION_RULE)
    }
}

/// The body of `POST /v1/runs/{runId}/watch/ack`: the session the reader watches and the id of the transition it acknowledges (a ULID:
/// the id of the record the transition comes from). A member the service does not know is refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WatchAckRequest {
    pub session: String,
    pub transition_id: String,
}

/// The answer of `POST /v1/runs/{runId}/watch/ack`: what the run now holds. `recorded` is false when the id was acknowledged before; the
/// stage keeps each id once. `acks` are the run's acknowledged ids in the order they were recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WatchAckResponse {
    pub run_id: String,
    pub session: String,
    pub transition_id: String,
    pub recorded: bool,
    pub acks: Vec<String>,
}
