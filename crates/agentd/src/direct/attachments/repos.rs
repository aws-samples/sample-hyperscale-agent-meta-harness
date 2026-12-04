//! Repositories a run reads besides its own (issue 1082, protocol 1.71.0): `<agent data>/context/read-repos/`.
//!
//! The repo-gateway staged each repository of the request's `readRepos` as `runs/<run>/input/read/<name>.bundle`. agentd's setup reads each
//! one with the run's own credentials into [`bundle_path`] (`<agent data>/read-bundles/<name>.bundle`), and [`place`] checks it out here:
//!
//! ```text
//! context/read-repos/              0755, made by agentd; the engine reads it and cannot write in it
//!   .agentd-placed                 0444, the marker: agentd made this directory, and a later attempt of the same run may replace it
//!   <name>/                        0555 folders and 0444 files: the tree of the branch at its commit, without `.git`
//! ```
//!
//! Each bundle must verify and hold the branch the request names, or the branch its `HEAD` stands on when the request names none. The checkout
//! runs git with agentd's guards (`crate::workspace::GIT_GUARDS`: no hooks, no attributes file, no file system monitor) and no system or global
//! configuration, in a private repository beside the bundle, with `core.symlinks=false`: a link in the tree becomes a small file that holds its
//! target, so nothing in the copy points outside it. No filter is configured, so none runs, and no submodule is entered. The attachments index
//! lists each copy ([`super::place::place_with_repos`]), so the engine finds them where it finds the user's files. Nothing here is in the work
//! tree, so nothing of it reaches a saved copy, the zip or a pull request. A failure ends the run before the engine starts and names the
//! repository; a failed placement removes what it made.

use crate::direct::context::ContextDir;
use crate::workspace::{GIT_GUARDS, passes_to_git};
use harness_protocol::direct::{ReadRepo, check_read_repos, read_branch};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The directory under the context directory.
pub const DIR: &str = "read-repos";
/// The directory under agent data that holds the downloaded bundles and the private repositories of the checkouts.
pub const BUNDLES: &str = "read-bundles";
/// The file that says agentd made the directory.
const MARKER: &str = ".agentd-placed";

/// One copy that was placed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadCopy {
    /// `cc:<name>`.
    pub repo: String,
    pub name: String,
    /// The full ref that was checked out (`refs/heads/<branch>`).
    pub git_ref: String,
    pub commit: String,
    pub path: PathBuf,
    /// The number of files in the copy.
    pub files: u64,
}

/// Where agentd's setup puts the bundle of `name`.
pub fn bundle_path(agent_data: &Path, name: &str) -> PathBuf {
    agent_data.join(BUNDLES).join(format!("{name}.bundle"))
}

fn io(what: &str, e: &std::io::Error) -> String {
    format!("read repositories: {what}: {}", e.kind())
}

/// One git call with agentd's guards, no system or global configuration, no prompt, links checked out as files and only the variables agentd
/// passes to every git call. It starts in `/`; every path is absolute. `what` names the step in an error.
fn git(what: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(GIT_GUARDS)
        .args(["-c", "core.symlinks=false", "-c", "submodule.recurse=false"])
        .args(args);
    cmd.env_clear();
    for (name, value) in std::env::vars_os() {
        if name.to_str().is_some_and(passes_to_git) {
            cmd.env(name, value);
        }
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir("/");
    let out = cmd.output().map_err(|e| io("git", &e))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let last = err
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        return Err(format!("git {what} failed: {}", last.trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Every folder under `dir` (and `dir`) writable again and every file 0644, so that agentd can remove a copy it made; a link is left alone.
fn make_writable(dir: &Path) -> Result<(), String> {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| io("a folder", &e))?;
    for entry in std::fs::read_dir(dir).map_err(|e| io("a folder", &e))? {
        let path = entry.map_err(|e| io("a folder", &e))?.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| io("a file", &e))?;
        if meta.file_type().is_dir() {
            make_writable(&path)?;
        } else if meta.file_type().is_file() {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
                .map_err(|e| io("a file", &e))?;
        }
    }
    Ok(())
}

/// Removes a directory agentd made, whatever modes it set inside.
fn remove(dir: &Path) -> Result<(), String> {
    make_writable(dir)?;
    std::fs::remove_dir_all(dir).map_err(|e| io("an earlier copy", &e))
}

/// Files 0444 and folders 0555 under `dir` (and `dir`), children first; returns the number of files. A link is never followed.
fn make_read_only(dir: &Path) -> Result<u64, String> {
    let mut files = 0;
    for entry in std::fs::read_dir(dir).map_err(|e| io("the copy", &e))? {
        let path = entry.map_err(|e| io("the copy", &e))?.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| io("the copy", &e))?;
        if meta.file_type().is_dir() {
            files += make_read_only(&path)?;
        } else if meta.file_type().is_file() {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444))
                .map_err(|e| io("the copy", &e))?;
            files += 1;
        } else {
            return Err(format!(
                "read repositories: {} is not a file or a folder",
                path.display()
            ));
        }
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555))
        .map_err(|e| io("the copy", &e))?;
    Ok(files)
}

/// Checks out every repository of `items` read-only in the context directory. An empty list makes nothing.
pub fn place(
    context: &ContextDir,
    agent_data: &Path,
    items: &[ReadRepo],
) -> Result<Vec<ReadCopy>, String> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    check_read_repos(items).map_err(|e| e.to_string())?;
    let dir = context.path().join(DIR);
    match std::fs::symlink_metadata(&dir) {
        Ok(m) if m.file_type().is_dir() => {
            if std::fs::symlink_metadata(dir.join(MARKER)).is_ok_and(|m| m.file_type().is_file()) {
                remove(&dir)?;
            } else {
                return Err(format!(
                    "read repositories: {} is already there and agentd did not make it",
                    dir.display()
                ));
            }
        }
        Ok(_) => {
            return Err(format!(
                "read repositories: {} exists and is not a directory",
                dir.display()
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io("the directory", &e)),
    }
    std::fs::create_dir(&dir).map_err(|e| io("the directory", &e))?;
    let result = place_all(&dir, agent_data, items);
    if result.is_err() {
        // Only what this call made: the directory did not exist (or was agentd's own) before it.
        let _ = remove(&dir);
    }
    result
}

fn place_all(dir: &Path, agent_data: &Path, items: &[ReadRepo]) -> Result<Vec<ReadCopy>, String> {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| io("the directory", &e))?;
    let mut marker = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o444)
        .open(dir.join(MARKER))
        .map_err(|e| io("the marker", &e))?;
    marker
        .write_all(b"read-repos\n")
        .map_err(|e| io("the marker", &e))?;
    items
        .iter()
        .map(|item| check_out(dir, agent_data, item))
        .collect()
}

fn check_out(dir: &Path, agent_data: &Path, item: &ReadRepo) -> Result<ReadCopy, String> {
    let repo = item.repo.to_string();
    let name = item
        .codecommit_name()
        .ok_or_else(|| format!("read repositories: {repo} is not a CodeCommit repository"))?;
    let fail = |why: String| format!("read repositories: {repo}: {why}");
    let bundle = bundle_path(agent_data, name);
    if !std::fs::symlink_metadata(&bundle).is_ok_and(|m| m.file_type().is_file()) {
        return Err(fail(
            "the copy the repository step staged is not here".to_string(),
        ));
    }
    let bundle_arg = bundle.display().to_string();
    // A private repository for the checkout, made anew; it is agentd's own, beside the bundle.
    let private = agent_data.join(BUNDLES).join(format!("{name}.git"));
    if std::fs::symlink_metadata(&private).is_ok() {
        remove(&private).map_err(fail)?;
    }
    let private_arg = private.display().to_string();
    git("init", &["init", "-q", "--bare", &private_arg]).map_err(fail)?;
    let git_dir = format!("--git-dir={private_arg}");
    git(
        "bundle verify",
        &[&git_dir, "bundle", "verify", "-q", &bundle_arg],
    )
    .map_err(fail)?;
    let heads = git(
        "bundle list-heads",
        &[&git_dir, "bundle", "list-heads", &bundle_arg],
    )
    .map_err(fail)?;
    let heads: Vec<(&str, &str)> = heads.lines().filter_map(|l| l.split_once(' ')).collect();
    let git_ref = match &item.branch {
        Some(b) => read_branch(b).ok_or_else(|| fail(format!("{b:?} is not a branch name")))?,
        None => {
            let head = heads.iter().find(|(_, r)| *r == "HEAD").map(|(s, _)| *s);
            heads
                .iter()
                .find(|(s, r)| Some(*s) == head && r.starts_with("refs/heads/"))
                .map(|(_, r)| (*r).to_string())
                .ok_or_else(|| fail("the staged copy names no branch".to_string()))?
        }
    };
    let commit = heads
        .iter()
        .find(|(_, r)| *r == git_ref)
        .map(|(s, _)| (*s).to_string())
        .ok_or_else(|| fail(format!("the staged copy holds no {git_ref}")))?;
    let refspec = format!("+{git_ref}:{git_ref}");
    git(
        "fetch",
        &[&git_dir, "fetch", "-q", "--no-tags", &bundle_arg, &refspec],
    )
    .map_err(fail)?;
    let dest = dir.join(name);
    std::fs::create_dir(&dest).map_err(|e| io("a copy", &e))?;
    let work_tree = format!("--work-tree={}", dest.display());
    git(
        "checkout",
        &[
            "-c",
            "core.bare=false",
            &git_dir,
            &work_tree,
            "checkout",
            "-q",
            "-f",
            &commit,
            "--",
            ".",
        ],
    )
    .map_err(fail)?;
    let files = make_read_only(&dest)?;
    Ok(ReadCopy {
        repo,
        name: name.to_string(),
        git_ref,
        commit,
        path: dest,
        files,
    })
}
