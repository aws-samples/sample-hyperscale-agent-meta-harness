//! Issue 1413 (protocol 1.90.0): why the repository part of a delivered run failed. A run whose push-pr call failed after every try stays
//! `complete` with its zip and its outcome label; the Run item, the run summary and the `delivery.ready` event carry a [`DeliveryProblem`]
//! that names the step (`push` or `pull-request`), the reason and, when the branch reached the repository, the branch.
//!
//! The repo-gateway marks an error that came after its push answered: the inner text of the error starts with [`pushed_note`]. run-session
//! reads it back with [`of_failure`]. The note counts only right after the variant's own prefix of the error text (`unavailable: `,
//! `invalid input: `, `access denied: ` or none) and only for the run's own branch, so a service text that quotes the words elsewhere
//! cannot make a run read as pushed. A message without the note is the step `push`: the delivery stopped at or before the push, and the
//! branch is not confirmed (a push that took effect while its answer was lost reads as `push` too).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::direct::MAX_DIRECT_DETAIL_CHARS;

/// The step of the repository delivery that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DeliveryStep {
    /// The delivery stopped at or before the push of `harness/<runId>`; the branch is not confirmed.
    Push,
    /// The branch was pushed and a later call (CreatePullRequest, an approval rule, a comment) failed.
    PullRequest,
    /// A step a later server names; this build never writes it, and a client shows such a problem with its reason only.
    #[serde(other)]
    Other,
}

/// Why the repository part of a delivered run failed (issue 1413). Written only for a run whose push-pr failed; a run without a pull request
/// by design and a run whose pull request opened carry none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryProblem {
    pub step: DeliveryStep,
    /// The failure's reason without the note of the push, on one line, control characters removed, never empty, at most 1,000 characters.
    pub reason: String,
    /// `harness/<runId>` of the run, present only for the step `pull-request`: the branch that reached the repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushed_branch: Option<String>,
}

/// The prefixes of the delivery error's text (`delivery::error::DeliveryError`'s Display): the note follows one of them or stands at the start.
const PREFIXES: [&str; 4] = ["unavailable: ", "invalid input: ", "access denied: ", ""];

/// The reason a problem names when the failure gave none and no error type is known.
pub const NO_REASON: &str = "the delivery call gave no reason";

/// The branch of a run's delivery: `harness/<runId>`.
pub fn run_branch(run_id: &str) -> String {
    format!("harness/{run_id}")
}

/// The fixed note at the start of the inner text of an error that came after the push answered.
pub fn pushed_note(branch: &str) -> String {
    format!("the branch {branch} was pushed; ")
}

/// The problem of the run `run_id` from the reason of its push-pr failure (the Lambda's `errorMessage`).
pub fn of_failure(run_id: &str, reason: &str) -> DeliveryProblem {
    of_failure_or(run_id, reason, None)
}

/// [`of_failure`] with the failure's error type, which is the reason when the message gives none.
pub fn of_failure_or(run_id: &str, reason: &str, error_type: Option<&str>) -> DeliveryProblem {
    let branch = run_branch(run_id);
    let note = pushed_note(&branch);
    let pushed = PREFIXES.iter().find_map(|p| {
        reason
            .strip_prefix(p)
            .and_then(|rest| rest.strip_prefix(note.as_str()))
            .map(|rest| format!("{p}{rest}"))
    });
    let (step, text, pushed_branch) = match pushed {
        Some(text) => (DeliveryStep::PullRequest, text, Some(branch)),
        None => (DeliveryStep::Push, reason.to_string(), None),
    };
    let mut cleaned = one_line(&text);
    if cleaned.is_empty() {
        cleaned = error_type
            .map(one_line)
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| NO_REASON.to_string());
    }
    DeliveryProblem {
        step,
        reason: cut_at_word(&cleaned, MAX_DIRECT_DETAIL_CHARS),
        pushed_branch,
    }
}

/// `text` on one line: a line break or tab is a space, every other control character is removed, runs of spaces are one, no space at the ends.
fn one_line(text: &str) -> String {
    let mapped: String = text
        .chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect();
    mapped
        .split(' ')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// At most `n` characters of `text`, cut at a space when the cut falls inside a word, and inside a word that is longer than the text kept.
fn cut_at_word(text: &str, n: usize) -> String {
    let head = crate::direct::head_chars(text, n);
    if head.len() == text.len() {
        return head.to_string();
    }
    let inside = !text[head.len()..].starts_with(' ') && !head.ends_with(' ');
    let cut = match (inside, head.rfind(' ')) {
        (true, Some(i)) if i > 0 => &head[..i],
        _ => head,
    };
    cut.trim_end().to_string()
}
