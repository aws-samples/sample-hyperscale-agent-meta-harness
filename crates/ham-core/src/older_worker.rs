//! The service's word that a session of the run needed something its older worker cannot take (issue 1247 part B, design (b)).
//!
//! During an update of the stage a run keeps the worker image its first session started on. When a later session of it needs a member that
//! image does not read (today only the repair of secret findings, for a worker older than release 5.61), the service starts no such session,
//! and writes one `run.waiting` event of the harness whose payload kind is [`KIND`] and whose `text` is the sentence the person sees:
//! "This run's worker is older than the stage: it cannot take <what>. The run goes on without it." [`OlderWorker::parse`] reads the event;
//! the conversation shows [`OlderWorker::text`] as a notice. Nothing here is an outcome of the run: the event changes no status and no label.

use crate::sanitize::sanitize_line;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::Value;

/// The `kind` of the payload (`harness_protocol::image_rows::OLDER_WORKER_CODE`).
pub const KIND: &str = harness_protocol::image_rows::OLDER_WORKER_CODE;

/// What the service said about the older worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OlderWorker {
    /// The sentence of the service, on one line.
    pub text: String,
}

impl OlderWorker {
    /// The word the event carries; `None` for every other event, for an agent's event and for an event without its sentence.
    pub fn parse(e: &Envelope) -> Option<Self> {
        if e.event_type != EventType::RunWaiting || e.authority != Authority::Harness {
            return None;
        }
        let Payload::Inline { value } = &e.payload else {
            return None;
        };
        if value.get("kind").and_then(Value::as_str) != Some(KIND) {
            return None;
        }
        let text = sanitize_line(value.get("text").and_then(Value::as_str)?);
        (!text.trim().is_empty()).then_some(OlderWorker { text })
    }

    /// The session the service did not start, as the event names it (`session`); `None` for an event without it.
    pub fn session_of(e: &Envelope) -> Option<u32> {
        Self::parse(e)?;
        let Payload::Inline { value } = &e.payload else {
            return None;
        };
        value
            .get("session")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
    }
}
