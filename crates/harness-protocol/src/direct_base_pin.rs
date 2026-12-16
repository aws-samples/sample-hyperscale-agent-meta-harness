//! The commit a run must start from (protocol 1.89.0, issue 1365): `ham ... --repo cc:<name> --base <branch>@<commit>` names the branch the
//! run starts from and the commit its tip must be. [`parse_base_pin`] is the one parse of the option's value, which `ham` calls: when the
//! text after the LAST `@` is 40 hex characters, it is the required commit (kept in lower case) and the text before it is the branch; 7 to 39
//! hex characters are refused in one sentence that asks for the full commit; any other text keeps the meaning `--base` always had, the whole
//! value being the branch name, `@` included.
//!
//! The start request carries the commit as `requiredBaseSha` beside `baseRef`, and [`required_base_sha_ok`] is the check of its form that
//! control-api (400 `invalid-base`), run-session and the repo-gateway make: 40 lowercase hex characters. The repo-gateway's stage step
//! compares the tip it fetched with it before it writes anything to the bucket, and refuses a tip that differs with
//! [`tip_differs_sentence`]; run-session's `start-session` refuses a staged base other than the required one, so a gateway that predates the
//! member cannot start such a run either. The stage runs when each run really starts, so a held run is checked then.

use std::fmt;

/// The length of a full commit id as git writes it.
pub const FULL_COMMIT_CHARS: usize = 40;

/// The fewest hex characters that read as an attempt at a commit after the last `@` (git's shortest abbreviation).
pub const MIN_SHORT_COMMIT_CHARS: usize = 7;

/// The value of `--base` split by [`parse_base_pin`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BasePin {
    /// The branch, as written (with `refs/heads/` when the user wrote it).
    pub branch: String,
    /// The commit the branch's tip must be, 40 lowercase hex characters; `None` when the value pins nothing.
    pub required_sha: Option<String>,
}

/// Why [`parse_base_pin`] refused a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BasePinError {
    /// 7 to 39 hex characters after the last `@`: an abbreviated commit, which the stage cannot compare exactly.
    ShortCommit { branch: String, commit: String },
    /// A full commit after an `@` with nothing before it.
    NoBranch(String),
}

impl fmt::Display for BasePinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ShortCommit { branch, commit } => write!(
                f,
                "--base {branch}@{commit}: {commit} is a short commit; give the full 40-character commit after the @ (git rev-parse {branch} prints it), or leave the @ part out to start from the branch tip"
            ),
            Self::NoBranch(commit) => write!(
                f,
                "--base @{commit} names no branch; write the branch before the @, as in --base main@{commit}"
            ),
        }
    }
}

fn is_hex(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The one parse of the value of `--base` (see the module documentation).
pub fn parse_base_pin(value: &str) -> Result<BasePin, BasePinError> {
    let plain = || BasePin {
        branch: value.to_string(),
        required_sha: None,
    };
    let Some((branch, after)) = value.rsplit_once('@') else {
        return Ok(plain());
    };
    if !is_hex(after) || after.len() < MIN_SHORT_COMMIT_CHARS || after.len() > FULL_COMMIT_CHARS {
        return Ok(plain());
    }
    if after.len() < FULL_COMMIT_CHARS {
        return Err(BasePinError::ShortCommit {
            branch: branch.to_string(),
            commit: after.to_string(),
        });
    }
    let sha = after.to_ascii_lowercase();
    if branch.is_empty() {
        return Err(BasePinError::NoBranch(sha));
    }
    Ok(BasePin {
        branch: branch.to_string(),
        required_sha: Some(sha),
    })
}

/// Whether `sha` has the form of the start member `requiredBaseSha`: 40 lowercase hex characters.
pub fn required_base_sha_ok(sha: &str) -> bool {
    sha.len() == FULL_COMMIT_CHARS
        && sha
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The first 12 characters of a commit, as the refusals name one.
fn short12(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// The repo-gateway's refusal of a branch whose tip is not the required commit: the branch, the repository, the tip and the required commit
/// (12 characters each), and that the run did not start.
pub fn tip_differs_sentence(branch: &str, repo: &str, tip: &str, required: &str) -> String {
    let branch = branch.strip_prefix("refs/heads/").unwrap_or(branch);
    format!(
        "--base {branch}@{}: the tip of {branch} in {repo} is {}, not the required commit {}, so the run did not start; start it again with the commit the branch holds now, or move {branch} back",
        short12(required),
        short12(tip),
        short12(required)
    )
}
