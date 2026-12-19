//! Issue 1413: the one line `ham watch` and `ham runs` show for a run whose repository delivery failed (`deliveryProblem`, protocol
//! 1.90.0). The run stays `complete` with its zip and its label; the line says that the pull request was not opened and why, and, when the
//! service confirmed it, which branch reached the repository.

use crate::sanitize::sanitize_line;
use harness_protocol::delivery_problem::{DeliveryProblem, DeliveryStep};

/// The row label of the line on the card of `ham watch`, as wide as the card's other labels.
pub const CARD_LABEL: &str = "Delivery  ";

/// `Delivered as a zip; the pull request was not opened: <reason>.`, and for the step `pull-request`
/// ` The branch <pushedBranch> was pushed.`; the step `push` and a step a later server names read with the reason only. The reason and the
/// branch are cleaned like every API string, and a reason that ends with a period gets no second one.
pub fn line(p: &DeliveryProblem) -> String {
    let reason = sanitize_line(&p.reason);
    let reason = reason.trim();
    let stop = if reason.ends_with('.') { "" } else { "." };
    let mut out = format!("Delivered as a zip; the pull request was not opened: {reason}{stop}");
    let branch = match (p.step, &p.pushed_branch) {
        (DeliveryStep::PullRequest, Some(b)) => Some(sanitize_line(b)),
        _ => None,
    };
    if let Some(b) = branch.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
        out.push_str(&format!(" The branch {b} was pushed."));
    }
    out
}
