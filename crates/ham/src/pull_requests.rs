//! The open pull requests of the stage's repositories (issue 1544): `ham doctor` counts them and `ham pr close` closes the old ones of ended
//! runs. CodeCommit is called with the person's own credentials in the stage's Region, because no role of the stage may list pull requests.
//! `ham pr close` changes nothing without `--yes`, and never a branch.

use crate::api::Api;
use crate::http::{ControlPlane, Response};
use crate::json_error::JsonError;
use crate::output::Output;
use ham_core::backends::Followed;
use ham_core::command::PrClose;
use ham_core::sanitize::sanitize_line;
use ham_core::throttle::{asked_to_slow_down, is_throttle_code};
use harness_protocol::common::{is_ulid, rfc3339_of_unix};
use harness_protocol::goal::GoalStatus;
use harness_protocol::target::RepoTarget;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinSet;

/// The code of a repository of the allowlist that someone deleted.
pub(crate) const GONE: &str = "RepositoryDoesNotExistException";
/// The code of a close of a pull request that is closed.
const CLOSED: &str = "InvalidPullRequestStatusUpdateException";
/// The code of a stage with no AWS account behind it (a stand-in).
pub(crate) const NO_ACCOUNT: &str = "no-account";
/// How many repositories are read at once.
pub(crate) const AT_ONCE: usize = 16;

/// An operation CodeCommit did not do: its error code and one sentence for the person.
pub(crate) struct Refused {
    pub code: String,
    pub said: String,
}

/// The error code of an answer, without the namespace in front of it; empty for an answer that is no error.
pub(crate) fn error_code(r: &Response) -> String {
    let body: Value = serde_json::from_slice(&r.body).unwrap_or_default();
    let code = body["__type"].as_str().unwrap_or_default();
    code.rsplit('#').next().unwrap_or_default().to_string()
}

async fn ask<P: ControlPlane>(
    api: &Api<P>,
    operation: &str,
    input: &Value,
) -> Result<Value, Refused> {
    let refused = |code: &str, said: String| {
        Err(Refused {
            code: code.to_string(),
            said,
        })
    };
    let r = match api.codecommit(operation, input).await {
        None => return refused(NO_ACCOUNT, "no AWS account stands behind this stage".into()),
        Some(Err(e)) => return refused("", format!("CodeCommit {operation}: {e}")),
        Some(Ok(r)) => r,
    };
    let body: Value = serde_json::from_slice(&r.body).unwrap_or_default();
    if r.status == 200 {
        return Ok(body);
    }
    let code = error_code(&r);
    let said = if code.starts_with("AccessDenied") {
        format!(
            "your credentials may not call codecommit:{operation}; the account's administrator can allow it for your role"
        )
    } else if is_throttle_code(&code) {
        asked_to_slow_down("CodeCommit")
    } else {
        let message = body["message"].as_str().unwrap_or_default();
        format!("CodeCommit {operation}: HTTP {} {code} {message}", r.status)
    };
    refused(&code, said)
}

/// How often and how long `ham pr close` waits when CodeCommit asks it to slow down: a full repository takes hundreds of calls, which are
/// slowed down for longer than the tries of one call last. That is about ten minutes for each call and no limit for the whole command: stopped
/// and run again, it goes on with what is still open.
const WAITS: u32 = 60;
const WAIT: Duration = Duration::from_secs(5);

/// How often `ham pr close` says that it still works (issue 1541).
const WORD: Duration = Duration::from_secs(10);

/// What `ham pr close` is at, shared by what reads at once.
#[derive(Default)]
pub(crate) struct Work {
    read: AtomicUsize,
    /// The allowlist is read, so `left` counts.
    listed: AtomicBool,
    left: AtomicUsize,
    closed: AtomicUsize,
    /// CodeCommit asked to slow down.
    slow: Notify,
}

/// [`ask`], again for as long as CodeCommit asks to slow down; without `work` a call is not asked again.
async fn patient<P: ControlPlane>(
    api: &Api<P>,
    operation: &str,
    input: &Value,
    work: Option<&Work>,
) -> Result<Value, Refused> {
    if let Some(work) = work {
        for _ in 0..WAITS {
            match ask(api, operation, input).await {
                Err(e) if is_throttle_code(&e.code) => {}
                answer => return answer,
            }
            work.slow.notify_one();
            tokio::time::sleep(WAIT).await;
        }
    }
    ask(api, operation, input).await
}

/// The ids of the open pull requests of the repository `name`.
pub(crate) async fn open_ids<P: ControlPlane>(
    api: &Api<P>,
    name: &str,
    work: Option<&Work>,
) -> Result<Vec<String>, Refused> {
    let mut input = json!({"repositoryName": name, "pullRequestStatus": "OPEN"});
    let mut ids = Vec::new();
    loop {
        let page = patient(api, "ListPullRequests", &input, work).await?;
        let of_page = page["pullRequestIds"].as_array().into_iter().flatten();
        ids.extend(of_page.filter_map(Value::as_str).map(str::to_string));
        match page["nextToken"].as_str() {
            Some(token) => input["nextToken"] = json!(token),
            None => return Ok(ids),
        }
    }
}

/// The name of a CodeCommit repository, the one kind a stage delivers to.
pub(crate) fn name_of(target: RepoTarget) -> Option<String> {
    match target {
        RepoTarget::CodeCommit { name } => Some(name),
        _ => None,
    }
}

/// Whether the run ended, read as its owner and else as an operator. A run the stage does not know, or does not show to the caller, has not.
async fn ended<P: ControlPlane>(api: &Api<P>, run_id: &str) -> Result<bool, Refused> {
    let read = match api.get_run(run_id).await {
        Err(e) if e.status() == Some(404) => api.admin_run(run_id).await,
        read => read,
    };
    match read {
        Ok(d) => Ok(d.summary.status != GoalStatus::Active),
        Err(e) if matches!(e.status(), Some(403 | 404)) => Ok(false),
        Err(e) => Err(Refused {
            code: String::new(),
            said: format!("run {run_id}: {e}"),
        }),
    }
}

/// `ham pr close`.
pub async fn close<P: ControlPlane>(api: &Api<P>, c: &PrClose, json: bool, out: &Output) -> i32 {
    let work = Arc::new(Work::default());
    let mut closing = std::pin::pin!(close_old(api, c, json, out, &work));
    let mut told = false;
    let ended = loop {
        tokio::select! {
            ended = &mut closing => break ended,
            () = work.slow.notified(), if !told => {
                told = true;
                out.err_line("ham: CodeCommit asks to slow down; this goes on and takes longer");
            }
            () = tokio::time::sleep(WORD) => out.err_line(if work.listed.load(Ordering::Relaxed) {
                format!(
                    "ham: still working: pull requests read: {}, closed: {}; repositories left: {}",
                    work.read.load(Ordering::Relaxed),
                    work.closed.load(Ordering::Relaxed),
                    work.left.load(Ordering::Relaxed)
                )
            } else {
                "ham: still working: the list of repositories is being read".to_string()
            }),
        }
    };
    match ended {
        Ok(()) => 0,
        Err(said) => {
            let said = sanitize_line(&said);
            out.err_line(format!("ham: {said}"));
            crate::json_error::write(out, &JsonError::error(&said));
            ham_core::exit::ERROR
        }
    }
}

/// The pull requests of `name` that `ham pr close` closes, and how many older ones stay open.
async fn old_of<P: ControlPlane>(
    api: &Api<P>,
    name: &str,
    before: u64,
    work: &Work,
) -> Result<(Vec<Value>, usize), Refused> {
    let (mut old, mut left_open) = (Vec::new(), 0);
    for id in open_ids(api, name, Some(work)).await? {
        let input = json!({"pullRequestId": id});
        let pr = patient(api, "GetPullRequest", &input, Some(work)).await?;
        work.read.fetch_add(1, Ordering::Relaxed);
        let pr = &pr["pullRequest"];
        let source = pr["pullRequestTargets"][0]["sourceReference"].as_str();
        let run_id = source.and_then(|s| s.strip_prefix("refs/heads/harness/"));
        let created = pr["creationDate"].as_f64().map(|s| s as u64);
        match (run_id, created) {
            (Some(run_id), Some(at)) if is_ulid(run_id) && at < before => {
                if ended(api, run_id).await? {
                    let at = rfc3339_of_unix(i64::try_from(at).unwrap_or_default());
                    old.push(json!({"repository": name, "pullRequestId": id, "runId": run_id, "createdAt": at, "closed": false}));
                } else {
                    left_open += 1;
                }
            }
            _ => {}
        }
    }
    Ok((old, left_open))
}

async fn close_old<P: ControlPlane>(
    api: &Api<P>,
    c: &PrClose,
    json: bool,
    out: &Output,
    work: &Arc<Work>,
) -> Result<(), String> {
    let api = crate::sharing::aimed(api, Followed::default()).await?;
    let names = match &c.repo {
        Some(name) => vec![name.clone()],
        None => {
            let listed = api.list_repos().await;
            let listed = listed.map_err(|e| format!("GET /v1/repos: {e}"))?;
            let targets = listed.into_iter().map(|r| r.target);
            targets.filter_map(name_of).collect()
        }
    };
    let before = crate::doctor::unix_now().saturating_sub(c.older_than_days.saturating_mul(86_400));
    work.left.store(names.len(), Ordering::Relaxed);
    work.listed.store(true, Ordering::Relaxed);
    let turns = Arc::new(Semaphore::new(AT_ONCE));
    let mut set = JoinSet::new();
    for (i, name) in names.into_iter().enumerate() {
        let (api, work, turns) = (api.clone(), work.clone(), turns.clone());
        set.spawn(async move {
            let _turn = turns.acquire().await;
            let found = old_of(&api, &name, before, &work).await;
            work.left.fetch_sub(1, Ordering::Relaxed);
            (i, name, found)
        });
    }
    let mut read = Vec::new();
    while let Some(one) = set.join_next().await {
        match one.map_err(|e| e.to_string())? {
            (_, _, Err(e)) if e.code == GONE && c.repo.is_none() => {}
            (i, _, Ok(found)) => read.push((i, found)),
            (_, name, Err(e)) => return Err(format!("cc:{name}: {}", e.said)),
        }
    }
    read.sort_unstable_by_key(|(i, _)| *i); // the order of the allowlist
    let left_open: usize = read.iter().map(|(_, (_, n))| n).sum();
    let mut old: Vec<Value> = read.into_iter().flat_map(|(_, (old, _))| old).collect();
    let mut stopped = None;
    for pr in &mut old {
        let word = |member: &str| pr[member].as_str().unwrap_or_default().to_string();
        let id = word("pullRequestId");
        let line = format!(
            "cc:{} pull request {id} of harness/{}, opened {}",
            word("repository"),
            word("runId"),
            word("createdAt")
        );
        if c.yes {
            let input = json!({"pullRequestId": id, "pullRequestStatus": "CLOSED"});
            let answer = patient(&api, "UpdatePullRequestStatus", &input, Some(work)).await;
            match answer {
                // It is closed already: someone closed or merged it since the list, or the answer of an earlier try was lost.
                Err(e) if e.code != CLOSED => {
                    stopped = Some(e.said);
                    break;
                }
                _ => {}
            }
            pr["closed"] = json!(true);
            work.closed.fetch_add(1, Ordering::Relaxed);
        }
        if !json {
            out.out_line(format!("{}{line}", if c.yes { "closed " } else { "" }));
        }
    }
    if json {
        out.out_line(json!({"pullRequests": old, "leftOpen": left_open}));
    }
    if let Some(said) = stopped {
        return Err(said);
    }
    if json {
        return Ok(());
    }
    out.out_line(format!(
        "{} open pull requests of ended runs are older than {} days; {}. The branches stay.",
        old.len(),
        c.older_than_days,
        if c.yes {
            "they were closed"
        } else {
            "nothing was closed, --yes closes them"
        }
    ));
    if left_open > 0 {
        out.out_line(format!(
            "{left_open} more stay open: their run still works, or the stage does not show it to you."
        ));
    }
    Ok(())
}
