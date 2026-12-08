//! Issue 1193: the branches of the run's own repository that the request names in `fetchBranches`, and what a `git fetch origin` in the session
//! says.
//!
//! The repo-gateway staged each branch as `runs/<run>/input/fetch/<i>.bundle` (`harness_protocol::store::s3::fetch_bundle_key`): the branch at
//! `refs/hamh/fetch/<i>` (`harness_protocol::direct::fetch_ref`) with what the run's base reaches left out. Before the engine starts, agentd's
//! setup downloads each one to `<agent data>/fetch/<i>.bundle`, a folder the engine's sandbox declares private ([`DIR`]), fetches it into the
//! session's clone as `refs/remotes/origin/<branch>` with agentd's git guards ([`place`]) and removes the file. The engine's user owns the
//! clone (step 8 of the setup), so its own git reads the refs and their objects: `git merge origin/<branch>` and `git merge-base
//! --is-ancestor <sha> origin/<branch>` work in the session. The copies of the work and the end bundle name only the harness's own refs, so
//! nothing of these refs is delivered except what the engine merges into its own branch.
//!
//! The clone's `origin` is agentd's private `input.bundle`, which the engine's user cannot open, so a fetch from it ended with a permission
//! error that names agentd's path. [`seal_origin`] points `origin` at a path that does not exist and makes its `uploadpack` a `printf` of one
//! pkt-line `ERR` with [`NO_FETCH`]: every fetch, pull and `ls-remote` of `origin` ends with `fatal: remote error: <NO_FETCH>`. It runs in
//! every session, before the setup reads the clone's `.git/config` as its start state (`workspace::GitState::snapshot`), so the end sequence
//! keeps it. The setting is in the clone's own configuration; it starts nothing but `printf`, which ignores the path git appends.

use crate::workspace::{Worktree, WsError, git_with_env};
use harness_protocol::direct::{check_fetch_branches, fetch_branch_name, fetch_ref};
use std::path::{Path, PathBuf};

/// The folder under the agent data directory where the branch bundles wait for their fetch; private to the engine's sandbox.
pub const DIR: &str = "fetch";

/// The sentence a `git fetch origin` in the session ends with.
pub const NO_FETCH: &str = "this session cannot fetch from the repository; start the run with --fetch-branch <branch> to bring a branch in as origin/<branch>";

/// Where `origin` points once sealed: no file is there, and the `uploadpack` command never opens it.
pub const SEALED_URL: &str = "/nonexistent/ham-no-fetch";

/// Where the bundle of the branch at place `i` is downloaded.
pub fn bundle_path(agent_data: &Path, i: usize) -> PathBuf {
    agent_data.join(DIR).join(format!("{i}.bundle"))
}

/// The `remote.origin.uploadpack` value: a `printf` of one pkt-line `ERR <NO_FETCH>` (four hex digits of length, the length counting
/// themselves). [`NO_FETCH`] holds no quote, so the single quotes hold it whole.
pub fn upload_pack() -> String {
    let pkt = format!("ERR {NO_FETCH}");
    format!("printf '%s' '{:04x}{pkt}'", pkt.len() + 4)
}

/// The words of a branch that could not be brought into the clone, for the setup's failure.
pub fn unplaced_words(branch: &str, why: &str) -> String {
    format!(
        "--fetch-branch {branch}: the branch could not be brought into the session's clone: {why}"
    )
}

/// Fetches each downloaded bundle into the clone as `refs/remotes/origin/<branch>` and removes the file. The list passes the protocol's check
/// again first. The first branch that fails is named.
pub async fn place(wt: &Worktree, agent_data: &Path, branches: &[String]) -> Result<(), String> {
    check_fetch_branches(branches).map_err(|e| e.to_string())?;
    for (i, b) in branches.iter().enumerate() {
        let name = fetch_branch_name(b).ok_or_else(|| unplaced_words(b, "no branch name"))?;
        let bundle = bundle_path(agent_data, i);
        let bundle_arg = bundle.display().to_string();
        let refspec = format!("+{}:refs/remotes/origin/{name}", fetch_ref(i));
        git_with_env(
            &wt.repo,
            &[
                "fetch",
                "-q",
                "--no-tags",
                "--no-write-fetch-head",
                &bundle_arg,
                &refspec,
            ],
            &[],
        )
        .await
        .map_err(|e: WsError| unplaced_words(b, &e.to_string()))?;
        let _ = std::fs::remove_file(&bundle);
    }
    Ok(())
}

/// Points the clone's `origin` at [`SEALED_URL`] with the `uploadpack` of [`upload_pack`], so a fetch of it says [`NO_FETCH`].
pub async fn seal_origin(wt: &Worktree) -> Result<(), WsError> {
    let pack = upload_pack();
    for args in [
        &["config", "remote.origin.url", SEALED_URL][..],
        &["config", "remote.origin.uploadpack", pack.as_str()][..],
    ] {
        git_with_env(&wt.repo, args, &[]).await?;
    }
    Ok(())
}
