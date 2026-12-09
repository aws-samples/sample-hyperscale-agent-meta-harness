//! The run's request (issue 1188): the committed file `.ham/toolchains`, read as a git blob at the run's original base commit, never from
//! the work tree. Every slice of one run reads the same list, whatever the engine did to the file since.
//!
//! The file is a regular blob (mode 100644 or 100755) of at most 4,096 bytes; `#` starts a comment, blank lines are skipped, and every
//! other line is one SHA-256 in 64 lowercase hex digits; at most four, no repeats. A symlink, a tree or a submodule at the path is
//! refused. A refusal names the line by its number and never repeats its text.

use crate::toolchains::record::valid_digest;
use crate::workspace::git_bytes_with_env;
use std::path::Path;

/// The path of the file in the repository.
pub const PATH: &str = ".ham/toolchains";
/// The most bytes the file may have.
pub const MAX_BYTES: u64 = 4096;
/// The most toolchains one run may name.
pub const MAX_DIGESTS: usize = 4;

/// The digests of `text`, in file order. The words name a line by its number.
pub fn parse(text: &[u8]) -> Result<Vec<String>, String> {
    let text = std::str::from_utf8(text).map_err(|_| format!("{PATH} is not UTF-8 text"))?;
    let mut out: Vec<(String, usize)> = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let n = i + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !valid_digest(line) {
            return Err(format!(
                "{PATH}: line {n} is not one SHA-256 of 64 lowercase hex digits"
            ));
        }
        if let Some((_, first)) = out.iter().find(|(d, _)| d == line) {
            return Err(format!(
                "{PATH}: line {n} repeats the digest of line {first}"
            ));
        }
        if out.len() == MAX_DIGESTS {
            return Err(format!(
                "{PATH} names more than {MAX_DIGESTS} toolchains; it may name at most 4"
            ));
        }
        out.push((line.to_string(), n));
    }
    Ok(out.into_iter().map(|(d, _)| d).collect())
}

/// The digests `.ham/toolchains` names at `base` in the repository `repo`: empty when the commit has no such path.
pub async fn read_at(repo: &Path, base: &str) -> Result<Vec<String>, String> {
    let spec = format!("{base}:{PATH}");
    let listing = git_bytes_with_env(repo, &["ls-tree", "-z", base, "--", PATH], &[])
        .await
        .map_err(|e| format!("{PATH} cannot be read at the run's base commit: {e}"))?;
    let Some(entry) = listing.split(|b| *b == 0).find(|e| !e.is_empty()) else {
        return Ok(Vec::new());
    };
    let entry = String::from_utf8_lossy(entry);
    let mut parts = entry.split_whitespace();
    let (mode, kind) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    match (mode, kind) {
        ("100644" | "100755", "blob") => {}
        ("120000", _) => {
            return Err(format!(
                "{PATH} is a symlink at the run's base commit; commit it as a plain file"
            ));
        }
        _ => {
            return Err(format!(
                "{PATH} is not a file at the run's base commit (a {kind}); commit it as a plain file"
            ));
        }
    }
    let size = git_bytes_with_env(repo, &["cat-file", "-s", &spec], &[])
        .await
        .map_err(|e| format!("{PATH} cannot be read at the run's base commit: {e}"))?;
    let size: u64 = String::from_utf8_lossy(&size)
        .trim()
        .parse()
        .unwrap_or(u64::MAX);
    if size > MAX_BYTES {
        return Err(format!(
            "{PATH} holds {size} bytes and may hold at most {MAX_BYTES}"
        ));
    }
    let text = git_bytes_with_env(repo, &["cat-file", "blob", &spec], &[])
        .await
        .map_err(|e| format!("{PATH} cannot be read at the run's base commit: {e}"))?;
    parse(&text)
}
