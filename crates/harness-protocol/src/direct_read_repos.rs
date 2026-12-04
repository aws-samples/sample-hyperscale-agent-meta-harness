//! Repositories a run reads besides its own (protocol 1.71.0): `ham ... --read cc:<name>[@<branch>]` sends them in the `readRepos` member of
//! the start request.
//!
//! The repo-gateway stages each one as [`crate::store::s3::read_bundle_key`] (`runs/<run>/input/read/<name>.bundle`) with the checks a run's
//! target gets (the stage's repository-name rule, the allowlist, the repository's account and Region). agentd checks each one out read-only
//! beside the work tree and lists it in the attachments index, so nothing of it reaches the work tree, a saved copy, the zip or a pull request.
//!
//! [`check_read_repos`] is the one check of `ham`, control-api (400 `invalid-read-repos`), the repo-gateway and agentd: CodeCommit
//! repositories only, a name that does not start with a dot (it names a key and a folder), each repository once, and a branch by the rule
//! of `baseRef` ([`read_branch`]). There is no count or size of its own: the request as a whole is held to
//! [`crate::direct::MAX_REQUEST_BYTES`].

use crate::target::RepoTarget;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

/// One repository of `readRepos`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadRepo {
    /// `cc:<name>`: a CodeCommit repository of the stage, on its allowlist.
    pub repo: RepoTarget,
    /// A branch (`main` or `refs/heads/main`); absent means the repository's default branch.
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

impl ReadRepo {
    /// The CodeCommit name, when the item names a CodeCommit repository.
    pub fn codecommit_name(&self) -> Option<&str> {
        match &self.repo {
            RepoTarget::CodeCommit { name } => Some(name.as_str()),
            _ => None,
        }
    }
}

/// Why [`check_read_repos`] refused a list. The text names the item as the user wrote it and the rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadRepoError {
    /// A repository of another host (`gh:`, `gl:`).
    NotCodeCommit(String),
    /// A name that starts with a dot.
    DotName(String),
    /// The same repository twice.
    Twice(String),
    /// A `ref` that is no branch name.
    BadBranch { name: String, branch: String },
}

impl fmt::Display for ReadRepoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotCodeCommit(repo) => write!(
                f,
                "--read takes a CodeCommit repository (cc:<name>); {repo} is not one"
            ),
            Self::DotName(name) => write!(
                f,
                "--read cc:{name}: a repository name here may not start with a dot"
            ),
            Self::Twice(name) => write!(
                f,
                "--read names cc:{name} twice; a run reads each repository once"
            ),
            Self::BadBranch { name, branch } => write!(
                f,
                "--read cc:{name}@{branch}: {branch:?} is not a branch name"
            ),
        }
    }
}

impl std::error::Error for ReadRepoError {}

/// The full ref of a branch (`refs/heads/<branch>`), by the rule the repo-gateway applies to `baseRef`: `refs/heads/` may be written, the
/// branch has only ASCII letters, digits, `.`, `_`, `/` and `-`, no empty part, no part that starts with `.` or ends with `.` or `.lock`, no
/// `..` and no leading `-`. `None` for anything else.
pub fn read_branch(branch: &str) -> Option<String> {
    let b = match branch.strip_prefix("refs/") {
        Some(rest) => rest.strip_prefix("heads/")?,
        None => branch,
    };
    let chars_ok = b
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'/' | b'-'));
    let parts_ok = b.split('/').all(|p| {
        !p.is_empty() && !p.starts_with('.') && !p.ends_with(".lock") && !p.ends_with('.')
    });
    if b.is_empty() || !chars_ok || !parts_ok || b.contains("..") || b.starts_with('-') {
        return None;
    }
    Some(format!("refs/heads/{b}"))
}

/// The one check of `readRepos`, in the order of the items: the first item that breaks a rule is named.
pub fn check_read_repos(items: &[ReadRepo]) -> Result<(), ReadRepoError> {
    let mut seen = BTreeSet::new();
    for item in items {
        let Some(name) = item.codecommit_name() else {
            return Err(ReadRepoError::NotCodeCommit(item.repo.to_string()));
        };
        if name.starts_with('.') {
            return Err(ReadRepoError::DotName(name.to_string()));
        }
        if !seen.insert(name) {
            return Err(ReadRepoError::Twice(name.to_string()));
        }
        if let Some(b) = &item.branch
            && read_branch(b).is_none()
        {
            return Err(ReadRepoError::BadBranch {
                name: name.to_string(),
                branch: b.clone(),
            });
        }
    }
    Ok(())
}
