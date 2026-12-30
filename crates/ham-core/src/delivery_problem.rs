//! Issue 1413: the one line `ham watch` and `ham runs` show for a run whose repository delivery failed (`deliveryProblem`, protocol
//! 1.90.0). The run stays `complete` with its zip and its label; the line says that the pull request was not opened and why, and, when the
//! service confirmed it, which branch reached the repository.

use crate::sanitize::sanitize_line;
use crate::state::RunView;
use harness_protocol::delivery_problem::{DeliveryProblem, DeliveryStep};

/// The row label of the line on the card of `ham watch`, as wide as the card's other labels.
pub const CARD_LABEL: &str = "Delivery  ";

/// The row of the card; `None` for a run without a problem. A reason that names the branch, as that of a full repository does, says all of the
/// row in the Detail row, so it stands on the card once (issue 1544).
pub fn card_row(v: &RunView) -> Option<String> {
    let p = v.delivery_problem.as_ref()?;
    let detail = v.result.as_ref().and_then(|r| r.detail.as_deref());
    let whole = p
        .pushed_branch
        .as_ref()
        .is_some_and(|b| p.reason.contains(b));
    let said = whole && detail.is_some_and(|d| d.contains(&p.reason));
    (!said).then(|| format!("{CARD_LABEL}{}", line(p)))
}

/// `Delivered as a zip; the pull request was not opened: <reason>.`, and for the step `pull-request`
/// ` The branch <pushedBranch> was pushed.` unless the reason names the branch; the step `push` and a step a later server names read with the reason only. The reason and the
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
    if let Some(b) = branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty() && !reason.contains(b))
    {
        out.push_str(&format!(" The branch {b} was pushed."));
    }
    out
}
