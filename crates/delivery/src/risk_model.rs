//! The model part of the risk report, the half of it that the packager owns. `run-session`'s op `score-risk` asks the utility
//! model once for a score of 0 to 3 and the evidence of each judged dimension ([`JUDGED`]) and writes `runs/<run>/evidence/risk-model.json`;
//! the packager reads that record with the run's other evidence objects and merges it here, by pinned code:
//!
//! - The record is used only when it is bound to the report: the same run, base, head, policy SHA-256 and fixed rules
//!   ([`crate::risk::EVALUATOR`]), and the policy of the base commit leaves the model part on (`model = "on"`, the default).
//! - Each judged dimension's score is `max(floor, model score, uncertainty floor)`. The model's score is read only as an integer of 0 to 3.
//!   A dimension is uncertain when the model gave no such score, gave no evidence, made a claim the product never makes (a word of
//!   `harness_protocol::direct::BANNED_CLAIM_WORDS`), or its record calls the finding unsupported or uncertain; an uncertain dimension's
//!   least score is [`UNCERTAINTY_FLOOR`]. A score of 0 to 3 that is unsupported or uncertain still counts in the maximum, as an escalation:
//!   it can only raise the dimension, never lower it, and the report shows it as unsupported. So the model can raise a score and never lower
//!   a fixed floor.
//! - The total, the disposition and the hard stops are computed by code from the scores and the fixed rules; whatever the record says of
//!   them is not read. An unjudged dimension keeps its floor.
//! - The model's evidence is shown as the model's own words, never as a fact of the change. A string or a reason of the record that holds a
//!   claim word is not shown: the report never says that a run was tested or verified.
//!
//! The validator's record carries what the model reads ([`model_input`]): the added lines of the changed text files, redacted and bounded.

use crate::risk::{AddedLine, DimensionScore, Facts, Report, ReportMode, disposition};
use serde_json::{Value, json};
use std::path::Path;

/// The dimensions the model judges: the ones whose risk the diff alone does not show.
pub const JUDGED: [&str; 5] = [
    "blast-radius",
    "reversibility",
    "spec-ambiguity",
    "verification-gaps",
    "architectural-novelty",
];
/// The least score of a judged dimension the model's answer left uncertain: missing evidence never scores zero.
pub const UNCERTAINTY_FLOOR: u8 = 1;
/// The name of the model's record among the run's evidence objects.
pub const RECORD: &str = "evidence/risk-model.json";
/// `schemaVersion` of `risk-model.json` that this code reads.
pub const RECORD_SCHEMA: u64 = 1;
/// The most bytes of the model's record the packager reads.
pub const MAX_RECORD_BYTES: u64 = 256 * 1024;
/// The most files, lines per file, characters per line and bytes in all of the excerpt the model reads.
pub const MAX_INPUT_FILES: usize = 40;
pub const MAX_INPUT_LINES: usize = 120;
pub const MAX_INPUT_LINE_CHARS: usize = 200;
pub const MAX_INPUT_BYTES: usize = 24 * 1024;
/// The most evidence strings and characters per string the report shows of the model's answer.
const MAX_EVIDENCE: usize = 5;
const MAX_EVIDENCE_CHARS: usize = 300;

/// The excerpt of the added lines that the model reads: for each changed text file in path order its added lines, each line redacted
/// (`ham_core::redact::redact_tokens`) and cut at [`MAX_INPUT_LINE_CHARS`], within [`MAX_INPUT_FILES`], [`MAX_INPUT_LINES`] and
/// [`MAX_INPUT_BYTES`]. `cut` says whether anything was left out.
pub fn model_input(facts: &Facts) -> Value {
    let mut files = Vec::new();
    let mut used = 0usize;
    let mut cut = false;
    for (path, lines) in &facts.added {
        if files.len() >= MAX_INPUT_FILES || used >= MAX_INPUT_BYTES {
            cut = true;
            break;
        }
        let path = ham_core::redact::redact_tokens(path);
        used += path.len();
        let mut out = Vec::new();
        for AddedLine { text, .. } in lines {
            if out.len() >= MAX_INPUT_LINES {
                cut = true;
                break;
            }
            let red = ham_core::redact::redact_tokens(text);
            let mut line: String = red.chars().take(MAX_INPUT_LINE_CHARS).collect();
            if line.len() < red.len() {
                cut = true;
                line.push_str(" [cut]");
            }
            if used + line.len() > MAX_INPUT_BYTES {
                cut = true;
                break;
            }
            used += line.len();
            out.push(Value::String(line));
        }
        files.push(json!({"path": path, "lines": out}));
    }
    json!({"files": files, "cut": cut})
}

/// What the packager or repo-gateway read of the model's record: its bytes, or why it could not.
#[derive(Clone, Debug)]
pub enum RecordRead {
    /// No record among the evidence objects: the op did not run (a stage without the step) or wrote nothing.
    Absent,
    /// The record was larger than [`MAX_RECORD_BYTES`] or not JSON.
    Unreadable(String),
    Read(Value),
}

impl RecordRead {
    /// The record in `file`, a downloaded evidence object.
    pub fn of_file(file: &Path) -> RecordRead {
        std::fs::read(file).map_or_else(
            |e| RecordRead::Unreadable(e.to_string()),
            |b| RecordRead::of_bytes(&b),
        )
    }
    pub fn of_bytes(bytes: &[u8]) -> RecordRead {
        if bytes.len() as u64 > MAX_RECORD_BYTES {
            return RecordRead::Unreadable(format!(
                "the record is {} bytes, over {MAX_RECORD_BYTES}",
                bytes.len()
            ));
        }
        match serde_json::from_slice::<Value>(bytes) {
            Ok(v) if v.is_object() => RecordRead::Read(v),
            _ => RecordRead::Unreadable("the record is no JSON object".into()),
        }
    }
}

/// Why a record is not this report's, or `None` when it is bound to it: the same schema, run, base, head, policy SHA-256 and fixed rules.
fn unbound(report: &Report, r: &Value) -> Option<String> {
    let checks: [(&str, bool); 6] = [
        (
            "schemaVersion",
            r["schemaVersion"].as_u64() == Some(RECORD_SCHEMA),
        ),
        ("runId", r["runId"].as_str() == Some(report.run_id.as_str())),
        ("base", r["base"] == report.base),
        (
            "headSha",
            r["headSha"].as_str() == Some(report.head_sha.as_str()),
        ),
        (
            "policySha256",
            r["policySha256"].as_str().is_some() && r["policySha256"] == report.policy["sha256"],
        ),
        (
            "fixedEvaluator",
            r["fixedEvaluator"].as_str() == Some(report.evaluator),
        ),
    ];
    checks.iter().find(|(_, ok)| !ok).map(|(member, _)| {
        format!("the model's record is not bound to this report: its {member} differs")
    })
}

/// Why a dimension whose evidence made a claim is uncertain. It holds no claim word itself.
pub const CLAIM_WHY: &str =
    "the model's evidence made a claim the report never makes, so that evidence is not shown";

/// The model's evidence strings of one entry, bounded and on one line each, and whether a string was left out because it holds a word of
/// `harness_protocol::direct::BANNED_CLAIM_WORDS`.
fn evidence_of(entry: &Value) -> (Vec<String>, bool) {
    let mut claimed = false;
    let kept = entry["evidence"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| {
                    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
                    s.chars().take(MAX_EVIDENCE_CHARS).collect::<String>()
                })
                .filter(|s| !s.is_empty())
                .filter(|s| {
                    let claim = harness_protocol::direct::banned_claim_word(s).is_some();
                    claimed |= claim;
                    !claim
                })
                .take(MAX_EVIDENCE)
                .collect()
        })
        .unwrap_or_default();
    (kept, claimed)
}

/// Merges one judged dimension: the model's score is read only as an integer of 0 to 3; an entry that is missing, holds no such score, no
/// evidence or a claim, or is marked uncertain or unsupported makes the dimension uncertain. The score is
/// `max(floor, model score, uncertainty floor)`: an unsupported score still counts, as an escalation, since it can only raise the score.
fn merge_one(d: &mut DimensionScore, entry: Option<&Value>) {
    let model = entry
        .and_then(|e| e["score"].as_u64())
        .filter(|s| *s <= 3)
        .and_then(|s| u8::try_from(s).ok());
    let (evidence, claimed) = entry.map(evidence_of).unwrap_or_default();
    let why = match entry {
        None => Some("the model's answer holds no entry for this dimension".to_string()),
        Some(_) if model.is_none() => Some("the model gave no score of 0 to 3".to_string()),
        Some(_) if claimed => Some(CLAIM_WHY.to_string()),
        Some(_) if evidence.is_empty() => {
            Some("the model gave no evidence for its score".to_string())
        }
        Some(e) if e["uncertain"] == true || e["supported"] == false => Some(
            e["why"]
                .as_str()
                .map(|w| w.chars().take(MAX_EVIDENCE_CHARS).collect::<String>())
                .filter(|w| harness_protocol::direct::banned_claim_word(w).is_none())
                .unwrap_or_else(|| {
                    "the model's finding is not supported by the change".to_string()
                }),
        ),
        Some(_) => None,
    };
    d.model_score = model;
    d.model_evidence = evidence;
    d.uncertain = why.is_some();
    d.uncertainty_floor = why.as_ref().map(|_| UNCERTAINTY_FLOOR);
    d.uncertain_why = why;
    d.score = d
        .floor
        .max(model.unwrap_or(0))
        .max(d.uncertainty_floor.unwrap_or(0));
    d.weighted = u32::from(d.score) * d.weight;
}

impl Report {
    /// Issue 762: merges the model's record into the zip's report ([`crate::risk_model`]). The record is used only when the base commit's
    /// policy leaves the model part on and the record is bound to this report; then each judged dimension's score is
    /// `max(floor, model score, uncertainty floor)`, and the total and the disposition are computed again from the scores, with the hard
    /// stops of the fixed rules. Otherwise the report keeps its floors, and `model` says why no model part is in it.
    pub fn merge_model(&mut self, read: &RecordRead) {
        let switch = match self.model_scoring {
            ReportMode::On => "on",
            ReportMode::Off => "off",
        };
        let not_used = |note: String| json!({"used": false, "switch": switch, "note": note});
        if self.model_scoring == ReportMode::Off {
            self.model = Some(not_used(
                "the base commit's policy says model = \"off\", so the report is the fixed rules' alone".into(),
            ));
            return;
        }
        let r = match read {
            RecordRead::Absent => {
                self.model = Some(not_used(
                    "no model result was recorded for this run (the step did not run, made no call, or its result was lost), so the report is the fixed rules' alone"
                        .into(),
                ));
                return;
            }
            RecordRead::Unreadable(why) => {
                self.model = Some(not_used(format!(
                    "the model's record could not be read: {why}"
                )));
                return;
            }
            RecordRead::Read(r) => r,
        };
        if let Some(note) = unbound(self, r) {
            self.model = Some(not_used(note));
            return;
        }
        let entries: Vec<&Value> = r["dimensions"]
            .as_array()
            .map(|a| a.iter().collect())
            .unwrap_or_default();
        for d in self
            .dimensions
            .iter_mut()
            .filter(|d| JUDGED.contains(&d.id))
        {
            merge_one(d, entries.iter().copied().find(|e| e["id"] == d.id));
        }
        self.total = self.dimensions.iter().map(|d| d.weighted).sum();
        let t = crate::risk::Thresholds {
            agent_draft: self.thresholds["agentDraft"]
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(6),
            human_led: self.thresholds["humanLed"]
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(11),
        };
        let stopped = !self.hard_stops.is_empty() || self.hard_stops_omitted > 0;
        self.disposition = disposition(self.total, stopped, &t);
        let text = |k: &str| {
            r.pointer(k)
                .and_then(Value::as_str)
                .filter(|s| harness_protocol::direct::banned_claim_word(s).is_none())
                .map(str::to_string)
        };
        self.model = Some(json!({
            "used": true, "switch": switch,
            "evaluator": text("/evaluator"), "state": text("/state"), "reason": text("/reason"),
            "promptSha256": text("/prompt/sha256"), "answerSchemaSha256": text("/answerSchemaSha256"),
            "id": text("/model/id"), "region": text("/model/region"), "maxTokens": r.pointer("/model/maxTokens").and_then(Value::as_u64),
            "judged": JUDGED, "uncertaintyFloor": UNCERTAINTY_FLOOR,
        }));
    }
}
