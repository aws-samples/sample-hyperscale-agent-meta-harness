//! Step 4 of the start: the marker of the session's start and what the run brings into its checkout and beside it.

use crate::direct::*;
use harness_protocol::direct::CopyMarker;

/// The marker of the commit this session starts on.
pub async fn start_marker(
    req: &DirectInvocationRequest,
    wt: &Worktree,
    restored: Option<&slice::Restored>,
    origin: &str,
) -> CopyMarker {
    // The storage says which commit this session starts on, before any engine work and before the starter commit of the harness: the
    // commit the service named for a later session (the restore check passed), the commit of the checkout for the first. A read of
    // this storage after a stop takes it as the proof that the session restored that commit. The number is the copy's own when the commit
    // is a copy agentd made, else 0. A marker that cannot be written is logged and the session goes on.
    let started_on = restored.map_or_else(|| origin.to_string(), |r| r.restore_head.clone());
    let started_count = workspace::git_with_env(&wt.repo, &["log", "-1", "--format=%s"], &[])
        .await
        .ok()
        .and_then(|subject| copy_number(&subject))
        .unwrap_or(0);
    CopyMarker {
        schema_version: marker::SCHEMA_VERSION,
        session: req.turn,
        count: started_count,
        head_sha: started_on,
    }
}

/// Writes the marker of the session's start to its storage; a refusal is a log line.
pub async fn write_start_marker(
    reads: &StartReads<'_>,
    run: &str,
    storage: Option<&storage_watch::StorageWatch>,
    marker: &CopyMarker,
    restored: Option<&slice::Restored>,
    repo_uri: &str,
    version: Option<String>,
) {
    let app = reads.session.app;
    // A later session that restored a saved copy of an earlier session, or the final bundle of one, hands the watch the
    // copy it started from with the marker of its start, so that a notice can name it when this session had stored no copy of
    // its own before its first refusal. Without a watch nothing is read.
    let start_marked = match (storage, restored) {
        (Some(_), Some(r)) => started_from(reads, run, r, repo_uri, version).await.map_or(
            storage_watch::Marked::Start,
            storage_watch::Marked::StartFrom,
        ),
        _ => storage_watch::Marked::Start,
    };
    if let Err(e) = write_marker(storage, &app.cfg.workspace_root, run, marker, start_marked).await
    {
        app.log
            .line(&format!("direct turn start marker: {}", scrub_detail(&e)));
    }
}

/// The branches of the run's own repository that the request names, in the clone; the prompt's line about their records.
pub async fn fetch_named_branches(
    reads: &StartReads<'_>,
    start: &StartDirectRunRequest,
    wt: &Worktree,
    folder: &str,
) -> Result<Option<String>, String> {
    let Session {
        app, req, hook_env, ..
    } = reads.session;
    let run = req.run_id.as_str();
    let agent_data = &hook_env.agent_data;
    // 4a'. Issue 1193: the branches of the run's own repository that the request names, which the repo-gateway staged under the run's own
    // input, fetched into the clone as `refs/remotes/origin/<branch>`; then the clone's `origin` is sealed, so a fetch in the session says
    // that it cannot fetch and how a branch comes in. Both before the start state of `.git/config` is read, so the end sequence keeps them.
    if start.fetch_branches.is_empty() {
        return Ok(None);
    }
    // Issue 1217: with the base branch the request names (`main` for a follow-up), so a nesting is named before any download.
    harness_protocol::direct::check_fetch_run(
        &start.target,
        harness_protocol::direct::clone_base(
            start.base_ref.as_deref(),
            start.continue_from.is_some(),
        ),
        &start.fetch_branches,
    )
    .map_err(|e| e.to_string())?;
    let bucket = request_bucket(req, "branches to fetch")?;
    mkdirs(&[&agent_data.join(fetch_branches::DIR)])?;
    for (i, b) in start.fetch_branches.iter().enumerate() {
        let uri = s3::uri(
            bucket,
            &harness_protocol::store::s3::fetch_bundle_key(run, i),
        );
        reads
            .get(
                "a branch to fetch",
                &uri,
                &fetch_branches::bundle_path(agent_data, i),
            )
            .await
            .map_err(|e| fetch_branches::unplaced_words(b, &e))?;
    }
    fetch_branches::place(wt, agent_data, &start.fetch_branches).await?;
    app.log.line(&format!(
        "direct turn fetched branches: {} into the clone as origin/<branch>",
        start.fetch_branches.len()
    ));
    // Issue 1239: the step for the records of a merged branch, in the records folder of the run; none when the records are off.
    Ok(records::Records::read_in(&wt.repo, folder)
        .base()
        .map(fetch_branches::merged_records_line))
}

/// The repositories the run reads, each branch in the clone and its bundle for the folder beside it.
pub async fn fetch_read_repos(
    reads: &StartReads<'_>,
    start: &StartDirectRunRequest,
    wt: &Worktree,
) -> Result<(), String> {
    let Session {
        app, req, hook_env, ..
    } = reads.session;
    let run = req.run_id.as_str();
    let agent_data = &hook_env.agent_data;
    // 4b. Issue 1082: the copies of the repositories the run reads, which the repo-gateway staged under the run's own input; the run's
    // credentials read that prefix. The attachments module checks each one out read-only beside the work tree. Issue 1207: each branch,
    // with its history, is fetched into the clone as `refs/remotes/read/<name>/<branch>` here, before step 8 gives the clone to the engine's
    // user, so every object folder the fetch makes is given with it; a fetch from the startup hook would leave them agentd's own. The bundle
    // stays for the hook's folder copy, and the same rule picks the branch for both (`attachments::repos::branch_in`).
    if start.read_repos.is_empty() {
        return Ok(());
    }
    harness_protocol::direct::check_read_repos(&start.read_repos).map_err(|e| e.to_string())?;
    let bucket = request_bucket(req, "read repositories")?;
    let bundles = agent_data.join(attachments::repos::BUNDLES);
    mkdirs(&[&bundles])?;
    for item in &start.read_repos {
        let Some(name) = item.codecommit_name() else {
            continue;
        };
        let uri = s3::uri(
            bucket,
            &harness_protocol::store::s3::read_bundle_key(run, name),
        );
        reads
            .get(
                "a repository to read",
                &uri,
                &attachments::repos::bundle_path(agent_data, name),
            )
            .await
            .map_err(|e| format!("read repositories: {}: {e}", item.repo))?;
    }
    let refs = attachments::repos::fetch_into_clone(
        wt,
        agent_data,
        &start.read_repos,
        app.cfg.direct.disk_low_mb,
        &disk::HostDisk::new(app.cfg.data_root.clone(), app.cfg.workspace_root.clone()),
        app.cfg.direct.workspace_limit_mb,
    )
    .await?;
    app.log.line(&format!(
        "direct turn fetched read repositories: {} into the clone as read/<name>/<branch>",
        refs.len()
    ));
    Ok(())
}

/// The files of `--attach` that did not fit in the request.
pub async fn fetch_uploads(
    reads: &StartReads<'_>,
    start: &StartDirectRunRequest,
) -> Result<(), String> {
    let Session {
        app, req, hook_env, ..
    } = reads.session;
    let run = req.run_id.as_str();
    let agent_data = &hook_env.agent_data;
    // 4c. Issue 1146: the files of `--attach` that did not fit in the request, which `ham` put under the run's own input before the run
    // started; the run's credentials read that prefix. Before any download, the files must fit on the root volume with its low-room mark
    // left free. The attachments module checks each file's size and SHA-256 and moves it beside the other attachments.
    if start.uploads.is_empty() {
        return Ok(());
    }
    harness_protocol::direct::check_uploads(&start.uploads, &start.attachments)
        .map_err(|e| e.to_string())?;
    let bucket = request_bucket(req, "uploaded files")?;
    let files = agent_data.join(attachments::uploads::DIR);
    mkdirs(&[&files])?;
    attachments::uploads::room(&files, &start.uploads, app.cfg.direct.disk_low_mb)?;
    for item in &start.uploads {
        let uri = s3::uri(
            bucket,
            &harness_protocol::store::s3::upload_key(run, &item.name),
        );
        reads
            .get(
                "an uploaded file",
                &uri,
                &attachments::uploads::path(agent_data, &item.name),
            )
            .await
            .map_err(|e| attachments::uploads::unread_words(&item.name, &e))?;
    }
    Ok(())
}
