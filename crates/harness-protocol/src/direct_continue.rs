//! A run that starts from the head an earlier run delivered.
//!
//! `ham continue RUN` sends the normal start request with one more member, `continueFrom`. control-api checks that the source run exists, belongs
//! to the caller and delivered a head, and stores the request with the head it resolved (`headSha` is then always present, so agentd can check the
//! seed). run-session passes `fromRun` to the repo-gateway, which stages the source run's verified bundle as the new run's `input/repo.bundle`, with
//! the delivered head as the checked-out commit. The member is accepted with the `s3-only` target and no `baseRef`, and with the CodeCommit
//! repository the source run used (no `baseRef`, or the source's own branch `harness/<runId>`). The prompt the engine receives is the user's own
//! text; nothing about the earlier run is injected.
//!
//! Issue 1503: a review of a later commit of the source run's own repository is the one start with the `s3-only` target that names a branch: the
//! source's own, pinned to that commit with `requiredBaseSha` (`ham_core::review::later_head`). The stored `headSha` is then that commit, and the
//! repo-gateway stages the branch in the place of the verified bundle.
//!
//! Before the first prompt of a follow-up the worker takes the lifecycle records that runs of the product wrote out of
//! the work tree in a commit of its own, when the stored request says `removeEarlierRecords: true` ([`removes_earlier_records`]). control-api is
//! the only writer of `true`: it stores it for the start of a follow-up of a run that reported done. `ham` sends `false` for
//! `run.remove_earlier_records = false`. Every other stored request holds no member, and the worker keeps the records as the releases before did.
//!
//! Everything here is re-exported from [`crate::direct`].

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The source of a follow-up run. `run_id` is the finished run; `head_sha` is the commit it delivered (40 lowercase hex).
///
/// On the wire from `ham`, `headSha` may be left out (the user asked for "the head this run delivered"); when it is present it must equal the
/// source run's delivered head, or the start is refused (409): the client continues from the commit it showed, or not at all. In the stored
/// request, and everywhere after control-api, `headSha` is present.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContinueFrom {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
}

/// The rule a [`ContinueFrom`] breaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContinueFromError {
    /// `runId` is not 26 letters and digits.
    BadRunId,
    /// `headSha` is not 40 lowercase hexadecimal digits.
    BadHeadSha,
}

impl std::fmt::Display for ContinueFromError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadRunId => write!(
                f,
                "continueFrom.runId must be a run id (26 letters and digits)"
            ),
            Self::BadHeadSha => write!(
                f,
                "continueFrom.headSha must be a full commit id (40 lowercase hexadecimal digits)"
            ),
        }
    }
}

impl std::error::Error for ContinueFromError {}

/// Checks the shape of a [`ContinueFrom`]. Whether the run exists, is the caller's and delivered that head is control-api's check.
pub fn check_continue_from(c: &ContinueFrom) -> Result<(), ContinueFromError> {
    if c.run_id.len() != RUN_ID_LEN || !c.run_id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(ContinueFromError::BadRunId);
    }
    if let Some(h) = &c.head_sha
        && !is_commit_id(h)
    {
        return Err(ContinueFromError::BadHeadSha);
    }
    Ok(())
}

/// Whether the worker takes the earlier run's lifecycle records out of the work tree before the first prompt: the
/// request is a follow-up (`continue_from` is present) and its `removeEarlierRecords` member is `true`. It is the one rule agentd reads.
/// An absent member keeps the records, as the releases before the member did, and so does `false`. Without `continueFrom` the member
/// means nothing. control-api is the only writer of `true`.
pub fn removes_earlier_records(continue_from: Option<&ContinueFrom>, member: Option<bool>) -> bool {
    continue_from.is_some() && member == Some(true)
}

/// Whether the worker takes the lifecycle records that runs of the product committed out of the work tree before the first prompt, in any
/// start. A follow-up (`continueFrom`) follows [`removes_earlier_records`]: only the service's `true`. A run with no link to the
/// run that wrote the records (a branch into which an earlier run's pull request was merged, a start on `harness/<runId>`) takes them out
/// unless the member is `false`, which a client sends for the user's `run.remove_earlier_records = false`.
pub fn removes_records_at_start(
    continue_from: Option<&ContinueFrom>,
    member: Option<bool>,
) -> bool {
    match continue_from {
        Some(_) => removes_earlier_records(continue_from, member),
        None => member != Some(false),
    }
}

/// The length of a run id (a ULID).
pub const RUN_ID_LEN: usize = 26;

/// Whether `s` is a full commit id: 40 lowercase hexadecimal digits.
pub fn is_commit_id(s: &str) -> bool {
    s.len() == 40
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
