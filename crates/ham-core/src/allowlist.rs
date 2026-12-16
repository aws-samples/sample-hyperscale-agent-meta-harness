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

/// Issue 1357: the most characters of [`refused_for_read`]: the bound at which run-session cuts the Run item's blocked reason
/// (`BLOCKED_REASON_CHARS` of `crates/run-session/src/finalize.rs`), so the run list and the status views show the whole reason.
pub const READ_REFUSAL_CHARS: usize = 1_000;

/// Issue 1357: the one reason for the repositories of `--read` (`readRepos`) that the stage does not admit, in the request's order:
/// `refused for --read: <why 1> | <why 2> | ...`. Each why is that repository's own sentence (the name rule's, the allowlist's, or another
/// check of a target), with its leading `refused: ` taken off. One why gives the sentence of one refused read. The API service refuses a
/// start with it before any run exists, `POST /v1/direct/runs/check` logs it, and the repo-gateway blocks a staged run with it. A list that
/// would pass [`READ_REFUSAL_CHARS`] keeps the whole sentences of the first repositories that fit and ends with `and N more`, the count of
/// the rest; the first repository is always named, so only a first sentence longer than the bound passes it.
pub fn refused_for_read<S: AsRef<str>>(whys: &[S]) -> String {
    let parts: Vec<&str> = whys
        .iter()
        .map(|w| {
            let w = w.as_ref();
            w.strip_prefix("refused: ").unwrap_or(w)
        })
        .collect();
    let whole = format!("refused for --read: {}", parts.join(" | "));
    if whole.chars().count() <= READ_REFUSAL_CHARS || parts.len() < 2 {
        return whole;
    }
    let mut keep = parts.len() - 1;
    loop {
        let line = format!(
            "refused for --read: {} | and {} more",
            parts[..keep].join(" | "),
            parts.len() - keep
        );
        if keep == 1 || line.chars().count() <= READ_REFUSAL_CHARS {
            return line;
        }
        keep -= 1;
    }
}
