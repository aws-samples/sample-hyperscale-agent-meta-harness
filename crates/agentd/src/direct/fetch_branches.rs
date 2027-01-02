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

/// The sentence a `git fetch origin` in the session ends with. The route of a running session carries the message's text, as every message
/// does (`ham say` refuses a message without it).
pub const NO_FETCH: &str = "this session cannot fetch from the repository; ham say <runId> '<text>' --fetch-branch <branch> brings a branch in as origin/<branch> while the run works, and a run started with --fetch-branch <branch> has it from the start";

/// Where `origin` points once sealed: no file is there, and the `uploadpack` command never opens it.
pub const SEALED_URL: &str = "/nonexistent/ham-no-fetch";

/// Where the bundle of the branch at place `i` is downloaded.
pub fn bundle_path(agent_data: &Path, i: usize) -> PathBuf {
    agent_data.join(DIR).join(format!("{i}.bundle"))
}

/// The `remote.origin.uploadpack` value: a `printf` of one pkt-line `ERR <NO_FETCH>` (four hex digits of length, the length counting
/// themselves and the bytes `printf` writes). The pkt-line is held in single quotes, and each single quote of [`NO_FETCH`] is written as
/// `'\''` (close, an escaped quote, open again), so the shell hands `printf` the sentence unchanged.
pub fn upload_pack() -> String {
    let pkt = format!("ERR {NO_FETCH}");
    let quoted = pkt.replace('\'', r"'\''");
    format!("printf '%s' '{:04x}{quoted}'", pkt.len() + 4)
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

/// Issue 1393: fetches the bundle of the branch a message brings in (`bundle`, the branch at `refs/hamh/fetch/m-<messageId>`) into the clone as
/// `refs/remotes/origin/<branch>` with agentd's git guards, as [`place`] does for the start's branches, and removes the file. The branch name
/// passes the protocol's rule again first.
pub async fn place_one(
    repo: &Path,
    bundle: &Path,
    message_id: &str,
    branch: &str,
) -> Result<(), String> {
    let name = fetch_branch_name(branch).ok_or_else(|| format!("{branch:?} is no branch name"))?;
    let bundle_arg = bundle.display().to_string();
    let refspec = format!(
        "+{}:refs/remotes/origin/{name}",
        harness_protocol::messages::message_fetch_ref(message_id)
    );
    let done = git_with_env(
        repo,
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
    .map(|_| ())
    .map_err(|e: WsError| e.to_string());
    let _ = std::fs::remove_file(bundle);
    done
}

/// Where the bundle of a message's branch is downloaded: `<agent data>/fetch/m-<messageId>.bundle`, the folder private to the engine's sandbox.
pub fn message_bundle_path(agent_data: &Path, message_id: &str) -> PathBuf {
    agent_data.join(DIR).join(format!("m-{message_id}.bundle"))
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

// ---- issue 1239: the records of a merged branch ------------------------------------------------------------------------------------
//
// Two runs from one base each commit their lifecycle records at the same paths, so a merge of one run's branch into the other leaves
// `<records>/lifecycle/GOAL.md`, `LOG.md` and `<records>/context/INDEX.md` unmerged. A run started with `--fetch-branch` and its records on
// gets [`merged_records_line`] before its first prompt: one shell command ([`merged_records_step`]) that merges `origin/<branch>` without
// committing, then takes the three record folders (`lifecycle/`, `research/`, `context/`) out of the merge, puts this run's back as HEAD has
// them, and writes the branch's record files, byte for byte from the branch's tip, into `<records>/lifecycle/runs/<run id>/` with their
// paths below the records folder kept ([`merged_run_folder`] names the folder). git then leaves no record path unmerged; a conflict of a
// product file stays for the engine, and the engine commits the merge. The folder is inside `lifecycle/`, which the self-check reads without
// recursion (`red/*.txt`, `research/*.md`), the goal loop's progress fingerprint leaves out, and the repository's own checks and public export
// leave out as run records. The branch's files are read from its tip with `git cat-file`, never moved with `git mv`, so git's rename detection
// cannot carry this run's edits into the copy. Only regular files are copied (a link or a submodule entry of the branch is not), and a file
// name that `git ls-tree` would have to quote is not copied.

/// The name the step runs under (`$0` of `sh -c`), which a `sh` error names.
pub const MERGED_RECORDS_NAME: &str = "ham-merge-records";

/// The folder below `<records>/lifecycle/runs/` that holds the records of the merged branch `branch`: its name without `refs/heads/` and
/// without a leading `harness/` (a delivered run's branch is `harness/<runId>`, so the folder is the run id), each `/` written as `-`.
pub fn merged_run_folder(branch: &str) -> String {
    let name = branch.strip_prefix("refs/heads/").unwrap_or(branch);
    name.strip_prefix("harness/")
        .unwrap_or(name)
        .replace('/', "-")
}

/// The shell text of the step for the records folder `folder` (`.ham`, or the folder the locator names). It takes the branch as its first
/// argument (`sh -c '<step>' ham-merge-records <branch>`), holds no single quote, and stops at the first command that fails. It refuses
/// (exit 2) while this run's records hold a change that is not committed, so nothing of them is lost, and goes on after `git merge` only
/// when a merge is in progress (a conflict); a merge that did not start stops it. A branch name of
/// the protocol (`read_branch`: letters, digits, `.`, `_`, `/` and `-`) needs no quoting inside the double quotes. The folder of
/// [`merged_run_folder`] is computed the same way here: the `sed` drops `refs/heads/` and a leading `harness/`, and `tr` writes `/` as `-`.
pub fn merged_records_step(folder: &str) -> String {
    format!(
        "set -e; B=\"$1\"; R=\"{folder}\"; \
         D=\"$R/lifecycle/runs/$(printf %s \"$B\" | sed -e s,^refs/heads/,, -e s,^harness/,, | tr / -)\"; \
         if [ -n \"$(git status --porcelain --ignore-submodules=none -- \"$R/lifecycle\" \"$R/research\" \"$R/context\")\" ]; then \
         echo \"$0: commit the records of this run first\" >&2; exit 2; fi; \
         git merge --no-commit --no-ff \"origin/$B\" || git rev-parse -q --verify MERGE_HEAD >/dev/null; \
         git rm -r -q -f --ignore-unmatch -- \"$R/lifecycle\" \"$R/research\" \"$R/context\"; \
         for p in lifecycle research context; do if git cat-file -e \"HEAD:$R/$p\" 2>/dev/null; then git checkout HEAD -- \"$R/$p\"; fi; done; \
         git ls-tree -r \"origin/$B\" -- \"$R/lifecycle\" \"$R/research\" \"$R/context\" | while read -r m t o f; do \
         case \"$m\" in 100644|100755) ;; *) continue;; esac; case \"$f\" in \\\"*) continue;; esac; \
         g=\"$D/${{f#\"$R\"/}}\"; mkdir -p \"$(dirname \"$g\")\"; git cat-file blob \"$o\" > \"$g\"; \
         if [ \"$m\" = 100755 ]; then chmod +x \"$g\"; fi; git update-index --add --cacheinfo \"$m,$o,$g\"; done; \
         git status --short"
    )
}

/// The line before the first prompt of a run with `--fetch-branch` and its records on, for the records folder `folder`: what the step does
/// and its exact command.
pub fn merged_records_line(folder: &str) -> String {
    format!(
        "Records of merged branches: when you merge a branch fetched as origin/<branch>, run this from the repository root in place of git merge: \
         sh -c '{}' {MERGED_RECORDS_NAME} <branch> (it merges origin/<branch> without committing, keeps the records of this run in {folder}/lifecycle, \
         {folder}/research and {folder}/context as HEAD has them, and puts the records of the branch unchanged in {folder}/lifecycle/runs/<run id>/, \
         <run id> being the branch name without harness/, each / as -); commit the records of this run before it; after it resolve any other conflict and commit the merge.",
        merged_records_step(folder)
    )
}
