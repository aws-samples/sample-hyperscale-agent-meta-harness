//! The repository allowlist of a stage, as a start and the repo-gateway say it (issue 1164): one sentence for a `cc:` repository that has no entry, and the
//! `code` of the answer that refuses a start for it. The repo-gateway refuses with the sentence when it stages the repository; the API service refuses a start
//! with it before any run exists, and `ham` shows it on the start line as `blocked: <sentence>`.

use harness_protocol::target::RepoTarget;

/// The `code` of the answer (HTTP 422) that refuses a start whose repository the stage has not allowed, or whose name the stage's repository-name rule does
/// not cover. Its `message` is the reason the repo-gateway would give.
pub const REPO_NOT_ALLOWED: &str = "repo-not-allowed";

/// The reason for a repository that has no allowlist entry: the operator command that adds it, never the key of the table.
pub fn not_on_allowlist(target: &RepoTarget) -> String {
    format!(
        "refused: {target} is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow {target}`"
    )
}
