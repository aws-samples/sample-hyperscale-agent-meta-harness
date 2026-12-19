//! The service's word that the head a run delivers is stored (issue 1350).
//!
//! When run-session's `plan-delivery` has checked the head it will deliver, and before the run is marked delivering, it writes one
//! `run.waiting` event of the harness whose payload kind is [`KIND`]: the session whose work is delivered, the head, where it comes from
//! (`final`, the bundle of the session's end, or `snapshot`, its last saved copy), the key of that bundle under the stage's bucket, and the
//! bundle's digest and version when agentd's record of the bundle carries them. `run-session` builds the payload with [`ArtifactReady`] and
//! the client reads it with [`ArtifactReady::parse`]. The kind is a constant of this crate alone (as `session_end::KIND` is): every reader of
//! `run.waiting` matches on its payload kind, so a client older than the payload accepts the event and shows nothing for it.
//!
//! It is a fact about a stored bundle, never a delivery: it changes no status and no label and shows no link, and the run's own checks can
//! still refuse the delivery afterwards. Only the run's completion record says how the run ended.

use crate::sanitize::sanitize_line;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The `kind` of the payload of the `run.waiting` event that says the head a run delivers is stored.
pub const KIND: &str = "artifact-ready";
/// `source`: the bundle the session wrote at its end.
pub const SOURCE_FINAL: &str = "final";
/// `source`: the session's last saved copy.
pub const SOURCE_SNAPSHOT: &str = "snapshot";

/// The payload of the `run.waiting` event of kind [`KIND`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactReady {
    /// [`KIND`].
    pub kind: String,
    /// The session (slice) whose work is delivered.
    pub session: u32,
    /// The head that is delivered: 40 hex characters.
    pub head_sha: String,
    /// [`SOURCE_FINAL`] or [`SOURCE_SNAPSHOT`].
    pub source: String,
    /// The key of the source bundle under the stage's bucket (`runs/<runId>/...`): no bucket name and no URL.
    pub object: String,
    /// The SHA-256 of the bundle (64 hex characters) when agentd's record of it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// The version of the bundle when agentd's record of it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
}

fn hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl ArtifactReady {
    /// The payload of a harness `run.waiting` event of kind [`KIND`]; `None` for every other event, for an event of another authority, and
    /// for a payload whose head is not 40 lowercase hex characters, whose source is neither word, whose object is not under `runs/<runId>/` of the
    /// event's run, or whose digest, when there is one, is not 64 lowercase hex characters. The version is made safe for a terminal.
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
        let mut a: ArtifactReady = serde_json::from_value(value.clone()).ok()?;
        let under = format!("runs/{}/", e.run_id);
        let object_ok = a.object.starts_with(&under)
            && a.object.len() > under.len()
            && !a.object.contains("..")
            && a.object == sanitize_line(&a.object);
        if !hex(&a.head_sha, 40)
            || ![SOURCE_FINAL, SOURCE_SNAPSHOT].contains(&a.source.as_str())
            || !object_ok
            || a.sha256.as_deref().is_some_and(|s| !hex(s, 64))
        {
            return None;
        }
        a.version_id = a.version_id.map(|v| sanitize_line(&v));
        Some(a)
    }

    /// The words of the source: `final bundle` or `last saved copy`.
    pub fn source_words(&self) -> &'static str {
        if self.source == SOURCE_SNAPSHOT {
            "last saved copy"
        } else {
            "final bundle"
        }
    }

    /// The first 12 characters of the head.
    pub fn short_head(&self) -> &str {
        self.head_sha.get(..12).unwrap_or(&self.head_sha)
    }
}
