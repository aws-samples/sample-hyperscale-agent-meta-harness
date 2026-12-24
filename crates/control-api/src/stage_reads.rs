//! The stage's Parameter Store reads of a run start, tried again and kept (issue 1329).
//!
//! A start reads up to three SSM parameters through [`Execution`]: the deployment ([`Execution::deployment`]: digest, source tree and release
//! label in one GetParameters), the Instances runtime parameter ([`Execution::instances_available`], only for `compute: instances`) and the
//! deploy lock ([`Execution::deploy_lock`]). Parameter Store's read throughput is shared by the account and Region, so a burst of a few hundred
//! starts in the same seconds is throttled, and before this module every start whose read was throttled answered 503 `unavailable`.
//! [`StageReads`] wraps the real adapter, passes every other call through unchanged, and changes only these three reads:
//!
//! - A read that may pass on a retry (`StoreError::Unavailable`: a throttle, a fault of SSM, no answer, a credential or clock failure of the
//!   moment) is tried again inside the request, at most [`Tries::tries`] times in all, with full jitter: before try `n + 1` a random pause from
//!   zero to `first_pause * 2^(n-1)`, at most `max_pause`. No try starts when its pause would end [`Tries::bound`] or later after the first try
//!   started. After the last try the read answers its last error, so the start answers the 503 `unavailable` it answered before. Any other
//!   error (a refusal of the stage's own setup, `StoreError::NotSetUp`: AccessDenied, a validation error) is answered at once, after one call;
//!   the deployment read has the same classes as the other two (`aws::may_pass`), and a start still answers its refusal with the 503
//!   `unavailable`. A read tried more than once writes one JSON line with `ssmRead`, `ssmReadTries` and `ssmReadOutcome` (`answered`,
//!   `unavailable` or `refused`), never the text SSM sent.
//! - The deployment is kept in the container for [`DEPLOYMENT_KEEP`] and the Instances answer for [`INSTANCES_KEEP`] (a stage without the
//!   runtime: [`INSTANCES_ABSENT_KEEP`]). They change only when a deploy writes them, and a deploy writes them while it holds the deploy lock:
//!   once a look at the lock finds the lock of a deploy at work (`admission::a_deploy_is_at_work`: the judgement `Closed` or `StartsAllowed`
//!   at the wall clock), both kept values are dropped and nothing is kept until a look finds no such lock. A lock that says `deploys=no` or
//!   that nobody renewed (older than `admission::STALE_AFTER_S`, or with no write time) keeps them: the build's deploy writes `deploys=no` only
//!   after the stage's record says `deployed`, and a stale lock is one the admission takes for gone. `deploy.sh --relabel` writes the release
//!   label under a `deploys=no` lock, so a copy may record the earlier label for up to [`DEPLOYMENT_KEEP`] (30 s), as it may when it sees no
//!   lock during the relabel.
//! - The deploy lock is kept for [`LOCK_KEEP`] at most, so a start sees a lock at most that long after it was taken.
//!
//! A read that failed is never kept. The clock is given to [`StageReads::with`], so the tests move it by hand.
//!
//! Issue 1329, part c: the Lambda puts [`crate::stage_values::StageValues`] under this module ([`StageReads::of_stage_values`]). On a stage
//! whose deploy wrote the function's variable `HAMH_STAGE_DEPLOYED`, the deployment and the Instances answer come from that variable with no
//! call, and the deploy lock is the harness table item `STAGE#deploy-lock`, read with one consistent GetItem: a start makes no Parameter Store
//! call. The tries, the keeps and the drop rule above stay as they are and apply to those reads too. The item read has words of its own in its
//! line (`stageRead` `deploy-lock-item`, `stageReadStore` `dynamodb`, `stageReadTries`, `stageReadOutcome`), so a tried DynamoDB read never
//! writes a line that says `ssmRead`. Under the lock of a deploy at work the values kept from the variable are dropped and asked again, and
//! `StageValues` answers from the variable again with no call: that is harmless. Without the variable every read here goes to Parameter Store
//! as before, with one `stageValuesFrom` line per call.

use crate::handler::{DeployLock, DeployedAs, Execution, StoreError};
use crate::stage_values::{LOCK_ITEM_READ, LockItem, StageValues};
use harness_protocol::api::v1::PromptHelpResponse;
use serde_json::Value;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long the deployment read (digest, source tree, release label) is kept: as long as the header's release label is kept
/// (`crate::version::LABEL_TTL`). The two are kept apart, so the label a new run records may differ from the header's for up to that long.
pub const DEPLOYMENT_KEEP: Duration = crate::version::LABEL_TTL;
/// How long an Instances answer that names a runtime is kept. A deploy never removes the Instances part of a stage.
pub const INSTANCES_KEEP: Duration = crate::version::LABEL_TTL;
/// How long the answer of a stage without the Instances runtime is kept: the short interval of the release label
/// (`crate::version::FALLBACK_TTL`), because the deploy that adds the runtime may write it at any moment.
pub const INSTANCES_ABSENT_KEEP: Duration = crate::version::FALLBACK_TTL;
/// How long a look at the deploy lock is kept. A start then admits a run at most this long plus the function's own limit (28 s) after a
/// deploy created the lock, inside the pause that setup makes after it takes the lock and before it looks for active runs (45 s).
pub const LOCK_KEEP: Duration = Duration::from_secs(2);

/// The SSM client of the start's reads: `config` with one attempt per call, so [`StageReads`] alone decides the tries and they never
/// multiply with the SDK's own (the shared configuration of the Lambda has the SDK's standard retries).
pub fn ssm_client(config: &aws_config::SdkConfig) -> aws_sdk_ssm::Client {
    aws_sdk_ssm::Client::from_conf(
        aws_sdk_ssm::config::Builder::from(config)
            .retry_config(aws_sdk_ssm::config::retry::RetryConfig::disabled())
            .build(),
    )
}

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

impl Tries {
    /// The tries of the Lambda: 6 tries, pauses of up to 100 ms doubling to up to 1.6 s (3.1 s at most in all), within 5 s of the first
    /// try. The three reads of a start then end well inside the function's limit of 28 s. Each try is one call: the Lambda's SSM client
    /// makes no retries of its own ([`ssm_client`]), so the tries do not multiply with the SDK's.
    pub const STANDARD: Tries = Tries {
        tries: 6,
        first_pause: Duration::from_millis(100),
        max_pause: Duration::from_millis(1_600),
        bound: Duration::from_secs(5),
    };

    /// The ceiling of the pause after `failed` failed tries (1 or more).
    fn ceiling(&self, failed: u32) -> Duration {
        self.first_pause
            .saturating_mul(1u32 << failed.saturating_sub(1).min(16))
            .min(self.max_pause)
    }
}

/// A full-jitter pause under `ceiling`: a random length from zero to the ceiling. Without randomness of the system the pause is the ceiling.
fn jittered(ceiling: Duration) -> Duration {
    let nanos = u64::try_from(ceiling.as_nanos()).unwrap_or(u64::MAX);
    match getrandom::u64() {
        Ok(r) if nanos < u64::MAX => Duration::from_nanos(r % (nanos + 1)),
        _ => ceiling,
    }
}

#[derive(Default)]
struct Kept {
    deployment: Option<(Instant, DeployedAs)>,
    /// When it was read, how long it is kept, and the answer.
    instances: Option<(Instant, Duration, bool)>,
    lock: Option<(Instant, Option<DeployLock>)>,
    /// The last look at the lock found the lock of a deploy at work (`admission::a_deploy_is_at_work`: its judgement is `Closed` or
    /// `StartsAllowed`): nothing else is kept until a look finds no lock or one that marks no deploy at work.
    locked: bool,
}

type Clock = Box<dyn Fn() -> Instant + Send + Sync>;
type Log = Box<dyn Fn(&str) + Send + Sync>;

/// The execution client of the Lambda: `inner` with the start's Parameter Store reads tried again and kept (see the module).
pub struct StageReads<E> {
    inner: E,
    tries: Tries,
    clock: Clock,
    log: Log,
    kept: Mutex<Kept>,
    /// Where the deploy lock is read, for the words of the line of a read tried more than once: the parameter (`ssmRead`), or the harness table
    /// item of `crate::stage_values` (`stageRead`), so a tried DynamoDB read never logs a line that names Parameter Store.
    lock_store: LockStore,
}

/// Where [`StageReads`] reads the deploy lock through its inner client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LockStore {
    Parameter,
    Item,
}

impl<E> std::fmt::Debug for StageReads<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StageReads")
            .field("tries", &self.tries)
            .finish_non_exhaustive()
    }
}

impl<E: Execution> StageReads<E> {
    /// The reads of the Lambda: [`Tries::STANDARD`], the system clock, the lines on standard output.
    pub fn new(inner: E) -> Self {
        Self::with(inner, Tries::STANDARD, Instant::now, |line: &str| {
            println!("{line}");
        })
    }

    /// The reads with the tries, the clock and the writer of the log lines the caller gives.
    pub fn with(
        inner: E,
        tries: Tries,
        clock: impl Fn() -> Instant + Send + Sync + 'static,
        log: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        Self {
            inner,
            tries,
            clock: Box::new(clock),
            log: Box::new(log),
            kept: Mutex::new(Kept::default()),
            lock_store: LockStore::Parameter,
        }
    }

    /// The execution client this wraps.
    pub fn inner(&self) -> &E {
        &self.inner
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        // A panic while the lock was held leaves values that were whole when they were stored.
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `call` tried by [`Tries`]: again after an `Unavailable`, answered at once for anything else.
    async fn tried<T, F, Fut>(&self, read: &str, mut call: F) -> Result<T, StoreError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, StoreError>>,
    {
        let first = (self.clock)();
        let mut tries = 0u32;
        loop {
            tries += 1;
            let res = call().await;
            let pause = match &res {
                Err(StoreError::Unavailable(_)) if tries < self.tries.tries => {
                    let pause = jittered(self.tries.ceiling(tries));
                    let since = (self.clock)().saturating_duration_since(first);
                    (since + pause < self.tries.bound).then_some(pause)
                }
                _ => None,
            };
            let Some(pause) = pause else {
                if tries > 1 {
                    self.said(read, tries, &res);
                }
                return res;
            };
            tokio::time::sleep(pause).await;
        }
    }

    fn said<T>(&self, read: &str, tries: u32, res: &Result<T, StoreError>) {
        let outcome = match res {
            Ok(_) => "answered",
            Err(StoreError::Unavailable(_)) => "unavailable",
            Err(_) => "refused",
        };
        let line = if read == LOCK_ITEM_READ {
            // Issue 1329, part c: the lock item of the harness table, in words of its own.
            serde_json::json!({
                "diagnostic": format!("the deploy lock item read of a run start was tried {tries} times: {outcome}"),
                "stageRead": read,
                "stageReadStore": "dynamodb",
                "stageReadTries": tries,
                "stageReadOutcome": outcome,
            })
        } else {
            serde_json::json!({
                "diagnostic": format!("the Parameter Store read {read} of a run start was tried {tries} times: {outcome}"),
                "ssmRead": read,
                "ssmReadTries": tries,
                "ssmReadOutcome": outcome,
            })
        };
        (self.log)(&line.to_string());
    }
}

impl<I: Execution, L: LockItem> StageReads<StageValues<I, L>> {
    /// The reads of the Lambda over the stage's values (issue 1329, part c): [`StageReads::new`], with the words of the lock item for a lock read
    /// tried more than once while the values read the item (the variable is there).
    pub fn of_stage_values(inner: StageValues<I, L>) -> Self {
        let item = inner.reads_item();
        let mut reads = Self::new(inner);
        reads.lock_store = if item {
            LockStore::Item
        } else {
            LockStore::Parameter
        };
        reads
    }

    /// [`StageReads::of_stage_values`] with the tries, the clock and the writer of the log lines the caller gives.
    pub fn of_stage_values_with(
        inner: StageValues<I, L>,
        tries: Tries,
        clock: impl Fn() -> Instant + Send + Sync + 'static,
        log: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        let item = inner.reads_item();
        let mut reads = Self::with(inner, tries, clock, log);
        reads.lock_store = if item {
            LockStore::Item
        } else {
            LockStore::Parameter
        };
        reads
    }
}

impl<E: Execution> Execution for StageReads<E> {
    async fn fetch_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &harness_protocol::target::RepoTarget,
        branch: &str,
    ) -> Result<crate::handler::BranchStage, StoreError> {
        // Issue 1393: one call, no keep and no try again; only a message that brings in a branch asks.
        self.inner
            .fetch_message_branch(run_id, message_id, repo, branch)
            .await
    }

    async fn stage_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &harness_protocol::target::RepoTarget,
        branch: &str,
        base: Option<&str>,
    ) -> Result<crate::handler::BranchStage, StoreError> {
        // Protocol 1.90.0 (issue 1393): one call, no keep and no try again, as for the stage at once.
        self.inner
            .stage_message_branch(run_id, message_id, repo, branch, base)
            .await
    }

    async fn enqueue_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &harness_protocol::target::RepoTarget,
        branch: &str,
        base: Option<&str>,
    ) -> Result<crate::handler::BranchStage, StoreError> {
        // Protocol 1.90.0 (issue 1393): one call, no keep and no try again.
        self.inner
            .enqueue_message_branch(run_id, message_id, repo, branch, base)
            .await
    }

    async fn base_exists(
        &self,
        repo: &harness_protocol::target::RepoTarget,
        base_ref: &str,
    ) -> Result<crate::handler::BaseRead, StoreError> {
        // Issue 1336: one call, no keep and no try again; only a check of a cc: target that names a base asks.
        self.inner.base_exists(repo, base_ref).await
    }

    async fn commit_exists(
        &self,
        repo: &harness_protocol::target::RepoTarget,
        commit: &str,
        delivered: &str,
    ) -> Result<bool, StoreError> {
        // Issue 1503: one call, no keep and no try again; only a refused review of a later commit asks.
        self.inner.commit_exists(repo, commit, delivered).await
    }

    async fn start(&self, name: &str, input: &Value) -> Result<(), StoreError> {
        self.inner.start(name, input).await
    }

    async fn deployment(&self) -> Result<DeployedAs, StoreError> {
        let now = (self.clock)();
        {
            let kept = self.kept();
            if let Some((at, d)) = &kept.deployment
                && !kept.locked
                && now.saturating_duration_since(*at) < DEPLOYMENT_KEEP
            {
                return Ok(d.clone());
            }
        }
        let d = self.tried("deployment", || self.inner.deployment()).await?;
        let mut kept = self.kept();
        if !kept.locked {
            kept.deployment = Some((now, d.clone()));
        }
        Ok(d)
    }

    async fn instances_available(&self) -> Result<bool, StoreError> {
        let now = (self.clock)();
        {
            let kept = self.kept();
            if let Some((at, keep, available)) = kept.instances
                && !kept.locked
                && now.saturating_duration_since(at) < keep
            {
                return Ok(available);
            }
        }
        let available = self
            .tried("instances-runtime", || self.inner.instances_available())
            .await?;
        let keep = if available {
            INSTANCES_KEEP
        } else {
            INSTANCES_ABSENT_KEEP
        };
        let mut kept = self.kept();
        if !kept.locked {
            kept.instances = Some((now, keep, available));
        }
        Ok(available)
    }

    async fn deploy_lock(&self) -> Result<Option<DeployLock>, StoreError> {
        let now = (self.clock)();
        if let Some((at, lock)) = &self.kept().lock
            && now.saturating_duration_since(*at) < LOCK_KEEP
        {
            return Ok(lock.clone());
        }
        let read = match self.lock_store {
            LockStore::Parameter => "deploy-lock",
            LockStore::Item => LOCK_ITEM_READ,
        };
        let lock = self.tried(read, || self.inner.deploy_lock()).await?;
        let mut kept = self.kept();
        // A deploy at work may write the values kept so far: they are dropped and read again while its lock is seen. A lock that deploys
        // nothing (`deploys=no`) or that nobody renewed marks no such deploy, so the values stay kept (`admission::a_deploy_is_at_work`).
        kept.locked = lock.as_ref().is_some_and(|l| {
            crate::admission::a_deploy_is_at_work(l, crate::admission::now_epoch_s())
        });
        if kept.locked {
            kept.deployment = None;
            kept.instances = None;
        }
        kept.lock = Some((now, lock.clone()));
        Ok(lock)
    }

    async fn tpm_quota(&self, region: &str, code: &str) -> crate::quota::QuotaRead {
        self.inner.tpm_quota(region, code).await
    }

    async fn tpm_use(&self, region: &str, model: &str, window_min: u32) -> crate::quota::QuotaRead {
        self.inner.tpm_use(region, model, window_min).await
    }

    async fn account_quota(&self, service: &str, code: &str) -> crate::quota::QuotaRead {
        self.inner.account_quota(service, code).await
    }

    async fn account_quota_of(&self, service: &str, code: &str) -> crate::quota::AccountQuota {
        self.inner.account_quota_of(service, code).await
    }

    async fn sessions_in_use(&self, window_min: u32) -> crate::quota::QuotaRead {
        self.inner.sessions_in_use(window_min).await
    }

    fn region(&self) -> Option<String> {
        self.inner.region()
    }

    async fn help_prompt(&self, prompt: &str) -> Result<PromptHelpResponse, StoreError> {
        self.inner.help_prompt(prompt).await
    }

    async fn request_tag_synonyms(&self, run_ids: &[String]) -> Result<bool, StoreError> {
        self.inner.request_tag_synonyms(run_ids).await
    }

    async fn start_hold(&self, name: &str, input: &Value) -> Result<(), StoreError> {
        self.inner.start_hold(name, input).await
    }

    async fn stop_hold(&self, name: &str, cause: &str) -> Result<(), StoreError> {
        self.inner.stop_hold(name, cause).await
    }

    async fn stop(&self, name: &str, cause: &str) -> Result<(), StoreError> {
        self.inner.stop(name, cause).await
    }

    // Issue 1420: the end of a run's pause is no value of the deploy; every call goes through.
    async fn end_pause(
        &self,
        token: &str,
        error: &str,
        cause: &str,
    ) -> Result<crate::handler::PauseEnd, StoreError> {
        self.inner.end_pause(token, error, cause).await
    }

    async fn version_image_protocol(
        &self,
        instances: bool,
        version: &str,
    ) -> Result<Option<String>, StoreError> {
        // Issue 1391: one call, no keep and no try again; only a message that names a model to a run pinned to `v<N>` without
        // `imageProtocol` asks.
        self.inner.version_image_protocol(instances, version).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i1329_the_ceiling_doubles_up_to_its_highest_and_a_pause_stays_under_it() {
        let t = Tries::STANDARD;
        let ceilings: Vec<u128> = (1..t.tries).map(|n| t.ceiling(n).as_millis()).collect();
        assert_eq!(ceilings, [100, 200, 400, 800, 1_600]);
        assert!(ceilings.iter().sum::<u128>() < t.bound.as_millis());
        assert_eq!(t.ceiling(40), t.max_pause);
        for _ in 0..200 {
            assert!(jittered(Duration::from_millis(400)) <= Duration::from_millis(400));
        }
        assert_eq!(jittered(Duration::ZERO), Duration::ZERO);
    }

    #[test]
    fn i1329_a_ceiling_too_long_to_draw_a_pause_from_is_the_pause_itself() {
        // A ceiling of u64::MAX nanoseconds or more (about 584 years) leaves no range to draw from: the pause is the ceiling.
        assert_eq!(jittered(Duration::MAX), Duration::MAX);
        let at_the_edge = Duration::from_nanos(u64::MAX);
        assert_eq!(jittered(at_the_edge), at_the_edge);
        // One nanosecond under it is still drawn from.
        let under = Duration::from_nanos(u64::MAX - 1);
        assert!(jittered(under) <= under);
    }
}
