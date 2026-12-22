//! Branches of the run's own repository whose history the session's clone gets (protocol 1.80.0, issue 1193): `ham ... --repo cc:<name>
//! --fetch-branch <branch>` sends them in the `fetchBranches` member of the start request.
//!
//! The repo-gateway's stage step asks the run's repository for each one before anything is written (a branch it lacks blocks the run before a
//! session starts), then writes one bundle per branch as [`crate::store::s3::fetch_bundle_key`] (`runs/<run>/input/fetch/<i>.bundle`, `i`
//! the branch's place in the list) with the branch at [`fetch_ref`] and the run's base left out. agentd fetches each one into the session's
//! clone as `refs/remotes/origin/<branch>` before the engine starts. Nothing of these refs is delivered except what the engine merges into its
//! own branch.
//!
//! [`check_fetch_branches`] is the one check of `ham`, control-api (400 `invalid-fetch-branches`), the repo-gateway and agentd: each a branch by
//! the rule of `--read` ([`read_branch`]) other than `HEAD` and a branch inside the folder `HEAD` (the clone's `origin/HEAD` names the base
//! branch), each branch once, compared as its full ref, and no branch beside a branch inside its folder (git cannot hold both refs). The list
//! has no count of its own (issue 1479): the start request's size ([`crate::direct::MAX_REQUEST_BYTES`]) bounds it, and
//! [`MAX_FETCH_BRANCHES`] is the most names a request within that size can hold.
//! [`check_fetch_target`] adds the target: only a run of an existing repository has a repository to fetch from.
//!
//! [`check_fetch_run`] adds the run's base branch (issue 1217) and is the check those callers make: the session's clone already holds the base
//! as `refs/remotes/origin/<base>`, so a branch that nests with it (base `main` and `main/x`, or base `main/x` and `main`) is refused with
//! one sentence that names both ([`check_fetch_base`]); the base itself may be fetched. [`clone_base`] is the base a caller knows: `main` for
//! a follow-up (the repo-gateway puts the delivered head on `main`), the request's `baseRef` otherwise. A run without `baseRef` starts from
//! the repository's default branch, which only the repo-gateway reads: its stage step checks the list against that branch before any fetch.

use crate::direct::read_branch;
use crate::target::RunTarget;
use std::collections::BTreeMap;
use std::fmt;

/// The shortest element of `fetchBranches` in the start request's JSON, in bytes: quote, one character, quote, comma.
pub const MIN_FETCH_BRANCH_JSON_BYTES: usize = 4;

/// The most branches one run fetches: the list has no count of its own, and no start request within
/// [`crate::direct::MAX_REQUEST_BYTES`] can hold more names than this (each takes at least [`MIN_FETCH_BRANCH_JSON_BYTES`]); issue 1479.
pub const MAX_FETCH_BRANCHES: usize =
    crate::direct::MAX_REQUEST_BYTES / MIN_FETCH_BRANCH_JSON_BYTES;

/// Why [`check_fetch_branches`] or [`check_fetch_target`] refused a list. The text names the branch as the user wrote it and the rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchBranchError {
    /// More than [`MAX_FETCH_BRANCHES`] branches, more than a start request within its size can hold; the number given.
    TooMany(usize),
    /// A name that is no branch name.
    BadBranch(String),
    /// The same branch twice (as the user wrote the second one).
    Twice(String),
    /// `HEAD`: `refs/remotes/origin/HEAD` of the session's clone names the base branch.
    Head(String),
    /// A branch inside the folder `HEAD` (`HEAD/x`): `refs/remotes/origin/HEAD` of the clone is a ref, so git cannot hold one below it (issue 1217).
    InsideHead(String),
    /// A branch and a branch inside its folder (as the user wrote them): git cannot hold both refs.
    Nested(String, String),
    /// A branch of the list and the run's base branch, one inside the other's folder (as written): the clone holds the base as
    /// `refs/remotes/origin/<base>` and git cannot hold both refs (issue 1217).
    NestsWithBase { branch: String, base: String },
    /// Branches beside an `--s3-only` run.
    S3Only,
    /// Branches beside a `--new-repo` run.
    NewRepo,
}

impl fmt::Display for FetchBranchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooMany(n) => write!(
                f,
                "--fetch-branch is given {n} times; a start request of at most {} bytes holds at most {} branches",
                crate::direct_request::group(crate::direct::MAX_REQUEST_BYTES),
                crate::direct_request::group(MAX_FETCH_BRANCHES)
            ),
            Self::BadBranch(b) => write!(f, "--fetch-branch {b}: {b:?} is not a branch name"),
            Self::Twice(b) => write!(
                f,
                "--fetch-branch names {b} twice; a run fetches each branch once"
            ),
            Self::Head(b) => write!(
                f,
                "--fetch-branch {b}: HEAD is no branch the session's clone can hold as origin/HEAD"
            ),
            Self::InsideHead(b) => write!(
                f,
                "--fetch-branch {b} nests with origin/HEAD, which the session's clone holds; a branch inside the folder HEAD cannot be fetched"
            ),
            Self::Nested(a, b) => write!(
                f,
                "--fetch-branch names {a} and {b}; a branch and a branch inside its folder cannot both be fetched"
            ),
            Self::NestsWithBase { branch, base } => write!(
                f,
                "--fetch-branch {branch} nests with the run's base branch {base}; a branch and a branch inside its folder cannot both be in the session's clone"
            ),
            Self::S3Only => f.write_str(
                "--fetch-branch brings in a branch of the run's own repository; an --s3-only run has none (use --repo cc:<name>)",
            ),
            Self::NewRepo => f.write_str(
                "--fetch-branch brings in a branch of the run's own repository; a --new-repo run has none yet (use --repo cc:<name>)",
            ),
        }
    }
}

impl std::error::Error for FetchBranchError {}

/// The one check of `fetchBranches`: the count first, then each name in the order of the list; the first one that breaks a rule is named.
/// A branch that nests with earlier ones is named beside the first of them in the list. Each name costs the number of its folders, never
/// the length of the list (issue 1479: a list may hold as many names as the start request can carry).
pub fn check_fetch_branches(branches: &[String]) -> Result<(), FetchBranchError> {
    if branches.len() > MAX_FETCH_BRANCHES {
        return Err(FetchBranchError::TooMany(branches.len()));
    }
    // Each full ref so far, with its place in the list; and each folder of a ref so far, with the first place of a ref inside it.
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut inside: BTreeMap<String, usize> = BTreeMap::new();
    for (i, b) in branches.iter().enumerate() {
        let Some(full) = read_branch(b) else {
            return Err(FetchBranchError::BadBranch(b.clone()));
        };
        if full == "refs/heads/HEAD" {
            return Err(FetchBranchError::Head(b.clone()));
        }
        // Issue 1217: the clone holds `refs/remotes/origin/HEAD`, so no ref can sit below it.
        if full.starts_with("refs/heads/HEAD/") {
            return Err(FetchBranchError::InsideHead(b.clone()));
        }
        if seen.contains_key(&full) {
            return Err(FetchBranchError::Twice(b.clone()));
        }
        // The folders of this ref (`refs/heads/a` and `refs/heads/a/b` of `refs/heads/a/b/c`): an earlier ref that is one of them holds this
        // one inside its folder, and an earlier ref inside this one's folder was recorded under it.
        let folders: Vec<&str> = full
            .char_indices()
            .filter(|&(at, c)| c == '/' && at > "refs/heads".len())
            .map(|(at, _)| &full[..at])
            .collect();
        let first = folders
            .iter()
            .filter_map(|f| seen.get(*f))
            .chain(inside.get(&full))
            .min();
        if let Some(&at) = first {
            return Err(FetchBranchError::Nested(branches[at].clone(), b.clone()));
        }
        for f in folders {
            inside.entry(f.to_string()).or_insert(i);
        }
        seen.insert(full, i);
    }
    Ok(())
}

/// [`check_fetch_branches`], then the target: a list that is not empty needs a run of an existing repository (`--repo cc:<name>`).
pub fn check_fetch_target(target: &RunTarget, branches: &[String]) -> Result<(), FetchBranchError> {
    check_fetch_branches(branches)?;
    if branches.is_empty() {
        return Ok(());
    }
    match target {
        RunTarget::Repo { .. } => Ok(()),
        RunTarget::S3Only => Err(FetchBranchError::S3Only),
        RunTarget::NewRepo { .. } => Err(FetchBranchError::NewRepo),
    }
}

/// Whether one full ref lies inside the other's folder (`refs/heads/a` and `refs/heads/a/b`).
fn nests(a: &str, b: &str) -> bool {
    a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

/// The base branch against which [`check_fetch_base`] checks a list: `main` for a follow-up (the repo-gateway puts the head the earlier run
/// delivered on `main`, whatever `baseRef` names), the request's `baseRef` otherwise, and `None` when the run starts from the repository's
/// default branch, which only the repo-gateway reads.
pub fn clone_base(base_ref: Option<&str>, follow_up: bool) -> Option<&str> {
    if follow_up { Some("main") } else { base_ref }
}

/// Issue 1217: the first branch of the list that nests with `base`, the run's base branch, is refused, both named as written. The base itself
/// passes (one ref), and so does every list beside no base or a base that is no branch name (the base's own check refuses that one).
pub fn check_fetch_base(base: Option<&str>, branches: &[String]) -> Result<(), FetchBranchError> {
    let Some((base, base_full)) = base.and_then(|b| read_branch(b).map(|full| (b, full))) else {
        return Ok(());
    };
    match branches
        .iter()
        .find(|b| read_branch(b).is_some_and(|full| nests(&full, &base_full)))
    {
        Some(b) => Err(FetchBranchError::NestsWithBase {
            branch: b.clone(),
            base: base.to_string(),
        }),
        None => Ok(()),
    }
}

/// The check of `ham`, control-api, the repo-gateway and agentd: [`check_fetch_target`], then [`check_fetch_base`] with the base the caller
/// knows ([`clone_base`]).
pub fn check_fetch_run(
    target: &RunTarget,
    base: Option<&str>,
    branches: &[String],
) -> Result<(), FetchBranchError> {
    check_fetch_target(target, branches)?;
    check_fetch_base(base, branches)
}

/// The ref that the bundle of the branch at place `i` of the list names: `refs/hamh/fetch/<i>`. It is no branch, so a clone of the bundle
/// makes no branch of it; agentd fetches it to `refs/remotes/origin/<branch>`.
pub fn fetch_ref(i: usize) -> String {
    format!("refs/hamh/fetch/{i}")
}

/// The branch name of a list item as the session sees it under `refs/remotes/origin/`: the name without `refs/heads/`. `None` for a name
/// that is no branch name.
pub fn fetch_branch_name(branch: &str) -> Option<String> {
    read_branch(branch).map(|full| full.trim_start_matches("refs/heads/").to_string())
}
