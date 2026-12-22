//! The CodeCommit GetRepository reads of repo-gateway, tried again inside the call (issue 1395).
//!
//! CodeCommit's GetRepository throughput is shared by the account and Region. A burst of run starts, each `stage` reading its own
//! repository and its `--read` repositories one after another (eight each in the burst of the issue), was throttled (`ThrottlingException`, "Rate exceeded"), and the run
//! machine's own five retries of `StageRepo`, at the same 5, 10, 20, 40 and 80 s for every run of the burst, blocked most of the runs at
//! planning. [`CodeCommitReads`] wraps the real adapter, passes every other call through unchanged, and changes only GetRepository:
//!
//! - A read that may pass on a retry (`DeliveryError::Unavailable`: a throttle, a 5xx, no answer) is tried again inside the call, at most
//!   [`Tries::tries`] times in all, with full jitter: before try `n + 1` a random pause from zero to `first_pause * 2^(n-1)`, at most
//!   `max_pause`. No try starts when its pause would end [`Tries::bound`] or later after the first try started. After the last try the read
//!   answers its last error, still `Unavailable`; at planning a throttle among them becomes `Throttled` (`crate::throttle`, issue 1395), so
//!   the run machine waits and tries again, and any other error keeps the run machine's own retries. `Ok`, `Ok(None)` (no such repository), `Invalid`
//!   and `Refused` are answered at once, after one call.
//! - Each try is one request: the adapter turns the SDK's own retries off for GetRepository alone (`aws::CodeCommitApi::get_repository`), so
//!   the tries do not multiply with the SDK's. Every other CodeCommit call keeps the SDK's standard retries.
//! - A read tried more than once writes one JSON line with `codecommitRead`, `repository`, `codecommitReadTries` and `codecommitReadOutcome`
//!   (`answered`, `unavailable` or `refused`), never the text CodeCommit sent.
//!
//! - Issue 1471: GetFolder, the listing of the op `pr-check`, is tried the same way: a busy listing is tried again with the same [`Tries`],
//!   and after the last try it answers its last error, still `Unavailable`, for the pull request check machine's Retry.
//!
//! The clock, the pause and the log are given to [`CodeCommitReads::with`], so the tests move the clock by hand and record the pauses.

use crate::error::DeliveryError;
use crate::gateway::{
    CodeCommit, Created, FolderListing, NewComment, NewPullRequest, PullRequestInfo, RepoMeta,
};
use std::future::Future;
use std::hash::{BuildHasher, RandomState};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How a read that may pass on a retry is tried again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tries {
    /// Tries in all, the first included.
    pub tries: u32,
    /// The ceiling of the pause before the second try; it doubles for each later try.
    pub first_pause: Duration,
    /// The highest ceiling of a pause.
    pub max_pause: Duration,
    /// No pause ends this long or later after the first try started.
    pub bound: Duration,
}

/// The operation names of the reads this module tries again.
const GET_REPOSITORY: &str = "GetRepository";
const GET_FOLDER: &str = "GetFolder";

impl Tries {
    /// The tries of the Lambda: 8 tries, pauses of up to 0.2 s doubling to up to 5 s (ceilings 0.2, 0.4, 0.8, 1.6, 3.2, 5 and 5 s: 16.2 s at
    /// most in all), within 30 s of the first try. A burst that a fixed retry would meet again at the same moment is spread over up to
    /// half a minute. A `stage` reads its repositories one after another (its own and its `--read` ones): with the eight reads of the issue,
    /// nine reads throttled to the end pause for at most 9 x 16.2 s (about 146 s) besides their requests, inside the function's 900 s with
    /// the git work.
    pub const STANDARD: Tries = Tries {
        tries: 8,
        first_pause: Duration::from_millis(200),
        max_pause: Duration::from_secs(5),
        bound: Duration::from_secs(30),
    };

    /// The ceiling of the pause after `failed` failed tries (1 or more).
    pub fn ceiling(&self, failed: u32) -> Duration {
        self.first_pause
            .saturating_mul(1u32 << failed.saturating_sub(1).min(16))
            .min(self.max_pause)
    }
}

/// A full-jitter pause under `ceiling`: a random length from zero to the ceiling. When no length can be drawn the pause is the ceiling.
/// The git calls that reach a remote draw their pauses here too (`git_tries`, issue 1430).
pub(crate) fn jittered(ceiling: Duration) -> Duration {
    let nanos = u64::try_from(ceiling.as_nanos()).unwrap_or(u64::MAX);
    if nanos == u64::MAX {
        return ceiling;
    }
    Duration::from_nanos(random_u64() % (nanos + 1))
}

/// A random number from the standard library: the hash of a counter under the random keys of a [`RandomState`], which the standard library
/// seeds from the system's randomness. The counter makes each draw differ within one process.
fn random_u64() -> u64 {
    static DRAWS: AtomicU64 = AtomicU64::new(0);
    RandomState::new().hash_one(DRAWS.fetch_add(1, Ordering::Relaxed))
}

/// A pause of the reads: `tokio::time::sleep` in the Lambda, a recorded length in the tests.
pub type PauseFuture = Pin<Box<dyn Future<Output = ()> + Send>>;
type Clock = Box<dyn Fn() -> Instant + Send + Sync>;
type Pause = Box<dyn Fn(Duration) -> PauseFuture + Send + Sync>;
type Log = Box<dyn Fn(&str) + Send + Sync>;

/// `inner` with its GetRepository tried again.
pub struct CodeCommitReads<C> {
    inner: C,
    tries: Tries,
    clock: Clock,
    pause: Pause,
    log: Log,
}

impl<C> std::fmt::Debug for CodeCommitReads<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeCommitReads")
            .field("tries", &self.tries)
            .finish_non_exhaustive()
    }
}

impl<C: CodeCommit> CodeCommitReads<C> {
    /// The reads of the Lambda: [`Tries::STANDARD`], the system clock, `tokio::time::sleep`, the line on standard output.
    pub fn new(inner: C) -> Self {
        Self::with(
            inner,
            Tries::STANDARD,
            Instant::now,
            |d: Duration| -> PauseFuture { Box::pin(tokio::time::sleep(d)) },
            |line: &str| println!("{line}"),
        )
    }

    /// The reads with the tries, the clock, the pause and the writer of the log line the caller gives.
    pub fn with(
        inner: C,
        tries: Tries,
        clock: impl Fn() -> Instant + Send + Sync + 'static,
        pause: impl Fn(Duration) -> PauseFuture + Send + Sync + 'static,
        log: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        Self {
            inner,
            tries,
            clock: Box::new(clock),
            pause: Box::new(pause),
            log: Box::new(log),
        }
    }

    /// The CodeCommit client this wraps.
    pub fn inner(&self) -> &C {
        &self.inner
    }

    /// GetRepository of `name` tried by [`Tries`]: again after an `Unavailable`, answered at once for anything else.
    async fn tried(&self, name: &str) -> Result<Option<RepoMeta>, DeliveryError> {
        self.tried_call(GET_REPOSITORY, name, || self.inner.get_repository(name))
            .await
    }

    /// One read `call` of the repository `name` tried by [`Tries`]: again after an `Unavailable`, answered at once for anything else.
    async fn tried_call<T, F, Fut>(
        &self,
        call: &str,
        name: &str,
        read: F,
    ) -> Result<T, DeliveryError>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<T, DeliveryError>>,
    {
        let first = (self.clock)();
        let mut tries = 0u32;
        loop {
            tries += 1;
            let res = read().await;
            let pause = match &res {
                Err(DeliveryError::Unavailable(_)) if tries < self.tries.tries => {
                    let pause = jittered(self.tries.ceiling(tries));
                    let since = (self.clock)().saturating_duration_since(first);
                    // A pause too long to add to the time already spent ends the tries too.
                    since
                        .checked_add(pause)
                        .is_some_and(|end| end < self.tries.bound)
                        .then_some(pause)
                }
                _ => None,
            };
            let Some(pause) = pause else {
                if tries > 1 {
                    self.said(call, name, tries, &res);
                }
                return res;
            };
            (self.pause)(pause).await;
        }
    }

    /// The one line of a read tried more than once: the operation, the repository, the tries and the outcome, never the service's text.
    fn said<T>(&self, call: &str, name: &str, tries: u32, res: &Result<T, DeliveryError>) {
        let outcome = match res {
            Ok(_) => "answered",
            Err(DeliveryError::Unavailable(_)) => "unavailable",
            Err(_) => "refused",
        };
        let line = serde_json::json!({
            "diagnostic": format!("the CodeCommit read {call} of {name} was tried {tries} times: {outcome}"),
            "codecommitRead": call,
            "repository": name,
            "codecommitReadTries": tries,
            "codecommitReadOutcome": outcome,
        });
        (self.log)(&line.to_string());
    }
}

impl<C: CodeCommit> CodeCommit for CodeCommitReads<C> {
    async fn get_repository(&self, name: &str) -> Result<Option<RepoMeta>, DeliveryError> {
        self.tried(name).await
    }

    async fn create_repository(
        &self,
        name: &str,
        description: &str,
        tags: &[(String, String)],
    ) -> Result<Created, DeliveryError> {
        self.inner.create_repository(name, description, tags).await
    }

    async fn create_branch(
        &self,
        repository: &str,
        branch: &str,
        commit_id: &str,
    ) -> Result<Created, DeliveryError> {
        self.inner
            .create_branch(repository, branch, commit_id)
            .await
    }

    async fn update_default_branch(
        &self,
        repository: &str,
        branch: &str,
    ) -> Result<(), DeliveryError> {
        self.inner.update_default_branch(repository, branch).await
    }

    async fn create_pull_request(
        &self,
        pr: &NewPullRequest,
    ) -> Result<PullRequestInfo, DeliveryError> {
        self.inner.create_pull_request(pr).await
    }

    async fn get_pull_request(
        &self,
        pull_request_id: &str,
    ) -> Result<PullRequestInfo, DeliveryError> {
        self.inner.get_pull_request(pull_request_id).await
    }

    async fn create_approval_rule(
        &self,
        pull_request_id: &str,
        name: &str,
        content: &str,
    ) -> Result<Created, DeliveryError> {
        self.inner
            .create_approval_rule(pull_request_id, name, content)
            .await
    }

    async fn post_comment(&self, c: &NewComment) -> Result<(), DeliveryError> {
        self.inner.post_comment(c).await
    }

    async fn close_pull_request(&self, pull_request_id: &str) -> Result<(), DeliveryError> {
        self.inner.close_pull_request(pull_request_id).await
    }

    /// Issue 1471: tried as GetRepository is.
    async fn get_folder(
        &self,
        repository: &str,
        commit: &str,
        path: &str,
    ) -> Result<FolderListing, DeliveryError> {
        self.tried_call(GET_FOLDER, repository, || {
            self.inner.get_folder(repository, commit, path)
        })
        .await
    }
}
