//! The run's one repair attempt after a refusal for secret findings alone.
//!
//! When the delivery gate refused a run's work for secret findings alone, the service plans one more session of the same run that is
//! told each flagged place, and writes one `run.waiting` event of the harness whose payload kind is [`KIND`]: the session of the
//! attempt, the places (rule id, path, start line, commit) and how many more places the list leaves out. The event never holds a
//! matched value. This module holds what the client says about it: [`SecretRepair::parse`] reads the event,
//! [`SecretRepair::sentence`] is the notice of the conversation and [`SecretRepair::card_row`] the row of the run card.
//!
//! Nothing here is an outcome of the run: the event changes no status and no label.

use crate::sanitize::sanitize_line;
use harness_protocol::direct::SecretFinding;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde::Deserialize;
use serde_json::Value;

/// The `kind` of the payload of the `run.waiting` event that announces the repair attempt (run-session's `repair::KIND`).
pub const KIND: &str = harness_protocol::direct_input::SECRET_REPAIR_KIND;

/// What the service told about the repair attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretRepair {
    /// The session of the attempt.
    pub session: u32,
    /// The places the event names.
    pub findings: Vec<SecretFinding>,
    /// The places past those the event names.
    pub left_out: u64,
    /// Issue 1247 part B: the service's word that the run's worker is older than the stage came for the same session after this event
    /// (`older_worker::OlderWorker`), so the repair session was not started.
    pub not_started: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wire {
    session: u32,
    #[serde(default)]
    findings: Vec<SecretFinding>,
    #[serde(default)]
    left_out: u64,
}

impl SecretRepair {
    /// The attempt the event announces; `None` for every other event.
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
        let w: Wire = serde_json::from_value(value.clone()).ok()?;
        Some(SecretRepair {
            session: w.session,
            findings: w.findings,
            left_out: w.left_out,
            not_started: false,
        })
    }

    /// Every place the scan flagged: those named and those left out.
    pub fn places(&self) -> u64 {
        self.findings.len() as u64 + self.left_out
    }

    /// The notice of the conversation: the session of the attempt, the first place by rule, path and line, how many more, whose
    /// outcome the run's label is, and how the work leaves.
    pub fn sentence(&self) -> String {
        let first = self.findings.first().map(|f| {
            format!(
                ": rule {} at {} line {}",
                clean(&f.rule_id),
                clean(&f.path),
                f.line
            )
        });
        let more = self.places().saturating_sub(1);
        let more = match (first.is_some(), more) {
            (true, 0) => String::new(),
            (true, 1) => ", and 1 more place".to_string(),
            (true, n) => format!(", and {n} more places"),
            (false, _) => String::new(),
        };
        format!(
            "The delivery check refused the work for what its secret scan flagged, so the harness started session {} to remove it{}{more}. \
             Its outcome is the repair session's. The harness then delivers the run's commits with each flagged string replaced, or the final tree as one new commit, scanned again.",
            self.session,
            first.unwrap_or_default()
        )
    }

    /// The row of the run card. It stays on the card of a run that ended blocked after the attempt, so it says the session was started
    /// to remove the places, never that it removed them.
    pub fn card_row(&self) -> String {
        if self.not_started {
            return format!(
                "Repair    session {} was not started: the run's worker is older than the stage and cannot take the repair of secret findings",
                self.session
            );
        }
        let places = match self.places() {
            1 => "1 place".to_string(),
            n => format!("{n} places"),
        };
        format!(
            "Repair    session {} was started to remove what the secret scan flagged at {places}; the outcome is the repair session's",
            self.session
        )
    }
}

fn clean(s: &str) -> String {
    sanitize_line(s)
}
