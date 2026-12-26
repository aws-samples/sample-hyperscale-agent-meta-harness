//! Issue 1503: the check of a start that reviews a later commit `C` of the reviewed run's own repository (`ham continue <runId> --review
//! --head <commit>`; `ham_core::review::later_head` tells such a request). It runs after the idempotency claim and before anything of the run
//! is written, so a refusal leaves no run, no execution and no cost of a model.
//!
//! The repository and the delivered head `P` come from the source run, never from the request. This service holds no CodeCommit permission: the
//! repo-gateway reads the repository, by the operation a message's branch is staged with (`stage-message-branch`, issue 1393). It writes one
//! bundle of the run's branch `harness/<runId>` without what `P` reaches to `runs/<new run>/input/fetch/m-<new run>.bundle`, a key this role
//! may read; the new run's own id stands in for a message id, so no message has that key. The first bytes of the bundle hold the answer:
//! the commit of the branch, which must be `C`, and the commits the bundle needs. git lists `P` among them exactly when `P` is an ancestor of
//! `C` other than `C` itself (`run-session`'s `tests/i1503_review_head.rs` holds that against real repositories).
//!
//! The stage of the run pins the branch to `C` again when the run really starts (`requiredBaseSha`), so a branch that moves in between blocks
//! the run before a session. A branch that takes longer to fetch than one call lasts answers 503; the client sends the same key again, which
//! names the same run and finds the bundle.

use crate::handler::{
    Blobs, BranchStage, Deps, Execution, ObjectPrefix, ReadOrRefused, Reply, Store, StoreError,
    error, unavailable,
};
use ham_core::review::run_branch;
use harness_protocol::bundle_header::{HEADER_BYTES_MAX, bundle_head_of, needs};
use harness_protocol::common::parse_utc_unix;
use harness_protocol::messages::{message_fetch_ref, stage_object_of};
use harness_protocol::store::s3;
use harness_protocol::target::RepoTarget;
use std::time::{Duration, Instant};

const RETRY: &str = "retry with the same Idempotency-Key";

/// How long one call waits for the gateway's bundle, counted from the start of the check. With the one read of a refusal after it
/// ([`crate::aws::COMMIT_EXISTS_TIMEOUT`]) and the writes of a start it stays inside the function's 28 s.
pub const WAIT: Duration = Duration::from_secs(16);

/// A bundle written at most this long ago is the one an earlier try of the same start asked for, whatever it says. An older one that says no
/// is read again from the repository, so a start that was refused can be sent again with the same key once the branch holds the commit. One
/// that says yes is used at any age ([`holds`]): the answer about two commits does not change, and the stage pins the branch again.
const FRESH_S: i64 = 90;

/// The later commit a start reviews, as the source run gives its parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Later {
    /// The reviewed run.
    pub run_id: String,
    /// The repository that run delivered to.
    pub repo: RepoTarget,
    /// The head it delivered.
    pub delivered: String,
    /// The commit to review.
    pub commit: String,
}

/// Why the start is refused, or `None` when the run's branch holds the commit and the delivered head is that commit or an ancestor of it.
/// `run_id` is the new run's id (the claim's). The caller has asked the stage's rule and allowlist about the repository.
pub async fn refusal<S: Store, B: Blobs, E: Execution>(
    l: &Later,
    run_id: &str,
    deps: &Deps<S, B, E>,
    wait: Duration,
) -> Option<Reply> {
    let began = Instant::now();
    let branch = run_branch(&l.run_id);
    let key = s3::message_fetch_bundle_key(run_id, run_id);
    let before = match look(&key, deps).await {
        Ok(o) => o,
        Err(e) => return Some(unavailable(&e, RETRY)),
    };
    let object = match before {
        Some(o) if fresh(&o) || holds(l, run_id, &o.bytes) => o,
        before => {
            let stage = deps.execution.stage_message_branch(
                run_id,
                run_id,
                &l.repo,
                &branch,
                Some(&l.delivered),
            );
            match tokio::time::timeout(wait, stage).await {
                Ok(Ok(BranchStage::Enqueued | BranchStage::Staged(_))) => {}
                Ok(Ok(BranchStage::Refused(why)) | Err(StoreError::NotSetUp(why))) => {
                    return Some(unread(l, &branch, &why));
                }
                Ok(Err(e)) => return Some(unavailable(&e, RETRY)),
                Err(_) => return Some(pending(l, &branch)),
            }
            match written(&key, before.as_ref(), deps, began, wait).await {
                Ok(Some(o)) => o,
                Ok(None) => return Some(pending(l, &branch)),
                Err(e) => return Some(unavailable(&e, RETRY)),
            }
        }
    };
    judge(l, &branch, run_id, &object, deps).await
}

/// The object at `key`; `None` while it is not there. A role that may not list the bucket gets 403 for an absent key, which is a refusal and
/// no outage.
async fn look<S: Store, B: Blobs, E: Execution>(
    key: &str,
    deps: &Deps<S, B, E>,
) -> Result<Option<ObjectPrefix>, StoreError> {
    Ok(
        match deps.blobs.read_or_refused(key, HEADER_BYTES_MAX).await? {
            ReadOrRefused::Object(o) => Some(o),
            ReadOrRefused::Refused(_) => None,
        },
    )
}

fn fresh(o: &ObjectPrefix) -> bool {
    o.last_modified
        .as_deref()
        .and_then(parse_utc_unix)
        .is_some_and(|at| crate::input::unix_now() - at <= FRESH_S)
}

/// The object the gateway writes, which is another one than `before`; `None` when it is not there within `wait` of `began`.
async fn written<S: Store, B: Blobs, E: Execution>(
    key: &str,
    before: Option<&ObjectPrefix>,
    deps: &Deps<S, B, E>,
    began: Instant,
    wait: Duration,
) -> Result<Option<ObjectPrefix>, StoreError> {
    let same = |o: &ObjectPrefix| {
        before.is_some_and(|b| {
            b.version_id == o.version_id && b.etag == o.etag && b.last_modified == o.last_modified
        })
    };
    let mut pause = Duration::from_millis(250);
    loop {
        if let Some(o) = look(key, deps).await?
            && !same(&o)
        {
            return Ok(Some(o));
        }
        if began.elapsed() + pause > wait {
            return Ok(None);
        }
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(Duration::from_secs(2));
    }
}

/// What the header of a bundle says: the commit of the branch and the commits the bundle leaves out.
fn header(run_id: &str, bytes: &[u8]) -> Option<(String, Vec<String>)> {
    let tip = bundle_head_of(bytes, &message_fetch_ref(run_id)).ok()?;
    Some((tip, needs(bytes).ok()?))
}

/// Whether the delivered head is the commit itself or an ancestor of it, for a bundle whose branch holds the commit.
fn later(l: &Later, left_out: &[String]) -> bool {
    l.commit == l.delivered || left_out.contains(&l.delivered)
}

/// Whether the bundle says that the branch holds the commit and the commit is a later state of the delivered head.
fn holds(l: &Later, run_id: &str, bytes: &[u8]) -> bool {
    header(run_id, bytes).is_some_and(|(tip, left_out)| tip == l.commit && later(l, &left_out))
}

async fn judge<S: Store, B: Blobs, E: Execution>(
    l: &Later,
    branch: &str,
    run_id: &str,
    object: &ObjectPrefix,
    deps: &Deps<S, B, E>,
) -> Option<Reply> {
    if let Err(why) = stage_object_of(&object.bytes) {
        return Some(unread(l, branch, &why));
    }
    let Some((tip, left_out)) = header(run_id, &object.bytes) else {
        return Some(unread(
            l,
            branch,
            "its bundle has no header that can be read",
        ));
    };
    let Later {
        run_id: run,
        repo,
        delivered,
        commit,
    } = l;
    if tip != *commit {
        // Another refusal is known already, so a gateway that cannot say whether the commit exists leaves that one.
        if let Ok(false) = deps.execution.commit_exists(repo, commit, delivered).await {
            return Some(error(
                422,
                "review-head-not-found",
                &format!(
                    "commit {commit} does not exist in {repo}, so it cannot be reviewed; run {run} delivered {delivered}, and nothing was started"
                ),
            ));
        }
        return Some(error(
            409,
            "review-head-not-the-tip",
            &format!(
                "the newest commit of {branch} in {repo} is {tip}, not commit {commit}; run {run} delivered {delivered}, and a review reads the newest commit of the run's own branch. Nothing was started: name {tip}, or push the commit to {branch} first"
            ),
        ));
    }
    if !later(l, &left_out) {
        return Some(error(
            409,
            "review-head-not-later",
            &format!(
                "commit {commit} of {branch} in {repo} is no later state of what run {run} delivered: the delivered head {delivered} is not an ancestor of it. Nothing was started"
            ),
        ));
    }
    None
}

/// The branch cannot be read, with the gateway's reason (without the name of the option it reads a message's branch for).
fn unread(l: &Later, branch: &str, why: &str) -> Reply {
    let why = why
        .strip_prefix(&format!("--fetch-branch {branch}: "))
        .unwrap_or(why);
    error(
        422,
        "review-head-unread",
        &format!(
            "commit {} cannot be reviewed: {branch}, the branch of run {}, could not be read from {}: {why}; nothing was started",
            l.commit, l.run_id, l.repo
        ),
    )
}

fn pending(l: &Later, branch: &str) -> Reply {
    error(
        503,
        "review-head-pending",
        &format!(
            "the stage is still reading {branch} from {} to compare commit {} with the delivered head; {RETRY}",
            l.repo, l.commit
        ),
    )
}
