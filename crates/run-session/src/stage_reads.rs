//! The stage's Parameter Store reads of run-session, tried again and kept (issue 1429).
//!
//! During an update with a few hundred active runs, the hold's looks and the session starts read the deploy lock, the worker runtime's ARN
//! and the protocol of its image with one uncached GetParameter each. Parameter Store's read throughput is shared by the account and Region, so
//! those reads were throttled, each throttled read answered `RunSessionUnavailable`, and the state machines' retries kept the rate up.
//! [`StageReads`] wraps the real adapter ([`AgentCoreSessions`]), passes every other call through unchanged and changes only these reads:
//! [`Sessions::deploy_lock`], [`Sessions::runtime_arn`], [`Sessions::instances_runtime_arn`], [`Sessions::image_protocol`] and
//! [`Sessions::capacity_provider_id`]. The rules are control-api's (`control_api::stage_reads`, issue 1329):
//!
//! - A read that may pass on a retry ([`may_pass`]: a throttle, HTTP 429 or 5xx, a credential or clock failure of the moment, no answer) is
//!   tried again inside the call by [`Tries::STANDARD`]: 6 tries in all, full-jitter pauses from up to 100 ms doubling to up to 1.6 s, and no
//!   try whose pause would end 5 s or later after the first try started. After the last try the read answers its last error as before
//!   (`RunSessionUnavailable`). Not found, AccessDenied and a value that is no runtime ARN are answered after one call, as before. A read tried
//!   more than once writes one JSON line with `ssmRead` (the parameter's name without `/hamh/<stage>/`), `ssmReadTries` and `ssmReadOutcome`
//!   (`answered`, `unavailable` or `refused`), never the text SSM sent.
//! - What the 5 s bound protects here: the function's time limit (300 s, 900 s on a stage with Instances compute; the orchestration stack
//!   (infra/lib/stacks/orchestration-direct.ts)). One call makes a few of these reads in a row (the hold's look: the lock, the runtime ARN and the protocol; a
//!   session start: a runtime ARN, the capacity provider id for Instances, and the protocol), and the tries of each end within 5 s plus the
//!   time of its last call, so they stay a small part of that limit and leave it to the session's own work. A throttle that lasts longer is
//!   left to the state machines' own retry of `RunSessionUnavailable` (up to 6 more attempts with pauses from 2 s or 5 s doubling, full
//!   jitter), which waits outside the function and costs no time of it. Under a lasting throttle one attempt makes up to 6 GetParameter calls
//!   per read, where the SDK's standard retries made 3.
//! - Each running copy of the function keeps the answer about the deploy lock (a lock, or no lock) for at most [`LOCK_KEEP`] (2 s), the
//!   runtime ARN and the Instances runtime ARN for at most [`DEPLOYMENT_KEEP`] (30 s), and an image protocol that names a protocol for the
//!   life of the copy, by its parameter name (the deploy writes each `protocol/v<N>` once, before `live` moves to it). A refused lock read
//!   (AccessDenied), a runtime parameter that is not found or holds no ARN, a protocol parameter that is not found or holds no protocol and
//!   every failed read are never kept. The capacity provider's id is never kept.
//! - Once a look at the lock finds the lock of a deploy at work (`control_api::admission::a_deploy_is_at_work` at the wall clock), every kept
//!   value is dropped and nothing is kept until a look finds no such lock. A lock that says `deploys=no` or that nobody renewed keeps them.
//!
//! Issue 1436: [`StageReads::of_stage`], which the Lambda uses, answers these reads from the function's variable `HAMH_STAGE_DEPLOYED` and reads
//! the deploy lock from the harness table item while the variable holds a value (`crate::stage_values`); the rules above then apply to the
//! item read and to the protocols the value does not name. While the last look at the lock found a deploy at work, the runtime ARNs and the
//! capacity provider's id are read from their parameters as above, not from the variable: that deploy may replace them before it writes the
//! variable again, and a session must be ended against the provider that started it. Without the value every read goes to Parameter Store as
//! above, with one `stageValuesFrom` line each.
//!
//! The SSM clients of these reads make one attempt per call (`control_api::stage_reads::ssm_client` in `wiring::wire`), so the tries never
//! multiply with the SDK's. The clock is given to [`StageReads::with`], so a test can move it by hand.
//!
//! The kept values live in this wrapper, not in a field of [`AgentCoreSessions`]: the adapter stays one call per ask (its own tests hold
//! that), and the tests that build the adapter field by field do not change. The wrapper dereferences to the adapter, so the wiring's
//! fields read as before, and `i1429_the_reads_define_every_method_of_the_sessions_port` fails when a method of [`Sessions`] has no
//! pass-through here (the Lambda would answer with the trait's default).

use crate::aws::{
    AgentCoreSessions, INSTANCES_NOT_DEPLOYED, RUNTIME_NOT_DEPLOYED, RuntimeParameter, SsmRead,
    capacity_provider_from, capacity_provider_of, get_parameter, lock_of, protocol_in, protocol_of,
    runtime_arn_from, runtime_arn_of,
};
use crate::error::RunSessionError;
use crate::ports::{Res, Sessions, StageLock};
use crate::stage_values::{StageDeployed, from_parameter_store};
use control_api::handler::{DeployLock, StoreError};
pub use control_api::stage_reads::{DEPLOYMENT_KEEP, LOCK_KEEP, Tries};
use control_api::stage_values::{DynamoLockItem, LOCK_ITEM_READ, LockItem as _};
use dispatcher::endpoints::EndpointState;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The codes with which AWS services answer a request they will not take now but may take later (control-api's list in `control_api::aws`,
/// which keeps it private; `d1429fix_the_code_lists_are_control_apis` fails when the two differ).
const THROTTLE_CODES: [&str; 6] = [
    "ThrottlingException",
    "Throttling",
    "ThrottledException",
    "RequestThrottledException",
    "TooManyRequestsException",
    "RequestLimitExceeded",
];

/// The codes of a credential or a clock that was wrong for a moment; the next attempt signs afresh (control-api's list, held equal to it by
/// the same test).
const CREDENTIAL_CODES: [&str; 6] = [
    "ExpiredTokenException",
    "ExpiredToken",
    "RequestExpired",
    "InvalidSignatureException",
    "SignatureDoesNotMatch",
    "UnrecognizedClientException",
];

/// Whether a GetParameter that failed may pass on a retry: a throttle, a fault of the service (HTTP 429 or 5xx), a credential or clock
/// failure of the moment, or a call that got no answer (timeout, connection, a reply that could not be read). A refusal of the call itself
/// (not found, AccessDenied, a name SSM does not accept) comes back the same every time, and so does a request that could not be built.
pub(crate) fn may_pass(read: &SsmRead) -> bool {
    use aws_sdk_ssm::error::{ProvideErrorMetadata as _, SdkError};
    let Err(e) = read else {
        return false;
    };
    match e.as_ref() {
        SdkError::ConstructionFailure(_) => false,
        SdkError::ServiceError(se) => {
            let status = se.raw().status().as_u16();
            status >= 500
                || status == 429
                || se
                    .err()
                    .code()
                    .is_some_and(|c| THROTTLE_CODES.contains(&c) || CREDENTIAL_CODES.contains(&c))
        }
        _ => true,
    }
}

/// The ceiling of the pause after `failed` failed tries (1 or more): `first_pause` doubling, at most `max_pause`.
pub fn ceiling(tries: &Tries, failed: u32) -> Duration {
    tries
        .first_pause
        .saturating_mul(1u32 << failed.saturating_sub(1).min(16))
        .min(tries.max_pause)
}

/// A full-jitter pause under `ceiling`: a length from zero to the ceiling, spread by the clock's nanoseconds and a count of the draws (this
/// crate has no source of randomness; the spread only has to keep the tries of copies of the function apart). A ceiling too long to draw
/// from (`u64::MAX` nanoseconds or more) is the pause itself.
pub fn jittered(ceiling: Duration) -> Duration {
    static DRAWS: AtomicU64 = AtomicU64::new(0);
    let nanos = u64::try_from(ceiling.as_nanos()).unwrap_or(u64::MAX);
    if nanos == u64::MAX {
        return ceiling;
    }
    let clock = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::from(d.subsec_nanos()));
    // The finalizer of splitmix64 over the clock and the count of draws.
    let mut z = clock
        ^ DRAWS
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    Duration::from_nanos(z % (nanos + 1))
}

/// The name of a parameter without its `/hamh/<stage>/` prefix, for the log line; a name of another form as it is.
pub fn short_name(name: &str) -> &str {
    name.strip_prefix("/hamh/")
        .and_then(|rest| rest.split_once('/'))
        .map(|(_, short)| short)
        .filter(|s| !s.is_empty())
        .unwrap_or(name)
}

fn now_epoch_s() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// Which kept runtime ARN.
#[derive(Clone, Copy)]
enum Arn {
    Runtime,
    Instances,
}

#[derive(Default)]
struct Kept {
    lock: Option<(Instant, StageLock)>,
    /// The last look at the lock found the lock of a deploy at work: nothing else is kept until a look finds none.
    locked: bool,
    runtime: Option<(Instant, String)>,
    instances: Option<(Instant, String)>,
    /// The protocol of each image protocol parameter that named one, by the parameter's name.
    protocols: HashMap<String, String>,
}

impl Kept {
    fn arn(&mut self, which: Arn) -> &mut Option<(Instant, String)> {
        match which {
            Arn::Runtime => &mut self.runtime,
            Arn::Instances => &mut self.instances,
        }
    }
}

type Clock = Box<dyn Fn() -> Instant + Send + Sync>;
type Log = Box<dyn Fn(&str) + Send + Sync>;

/// Issue 1436: what the deploy wrote for this function (its variable) and the reader of the lock item, while the variable holds a value.
struct Deployed {
    values: StageDeployed,
    item: DynamoLockItem,
}

/// The sessions adapter of the Lambda: [`AgentCoreSessions`] with its stage reads tried again and kept (see the module).
pub struct StageReads {
    inner: AgentCoreSessions,
    tries: Tries,
    clock: Clock,
    log: Log,
    kept: Mutex<Kept>,
    /// Issue 1436: the values of the function's variable and the lock item; `None` reads the parameters.
    deployed: Option<Deployed>,
    /// Issue 1436: each read that goes to Parameter Store writes its `stageValuesFrom` line ([`StageReads::of_stage`] only).
    counts_parameter_reads: bool,
}

impl std::fmt::Debug for StageReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StageReads")
            .field("inner", &self.inner)
            .field("tries", &self.tries)
            .field("fromVariable", &self.deployed.is_some())
            .finish_non_exhaustive()
    }
}

/// The adapter's fields (the parameters' names, the clients) read through the wrapper as before.
impl std::ops::Deref for StageReads {
    type Target = AgentCoreSessions;
    fn deref(&self) -> &AgentCoreSessions {
        &self.inner
    }
}

impl StageReads {
    /// The reads of the Lambda: [`Tries::STANDARD`], the system clock, the lines on standard output.
    pub fn new(inner: AgentCoreSessions) -> Self {
        Self::with(inner, Tries::STANDARD, Instant::now, |line: &str| {
            println!("{line}");
        })
    }

    /// The reads with the tries, the clock and the writer of the log lines the caller gives.
    pub fn with(
        inner: AgentCoreSessions,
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
            deployed: None,
            counts_parameter_reads: false,
        }
    }

    /// Issue 1436: the reads of the Lambda on its stage. With `deployed` (the value of the function's variable, `StageDeployed::from_lookup`) the
    /// runtime ARNs, the capacity provider's id and the protocols it names come from it with no call, and the deploy lock is the lock item `item`
    /// reads; without it every read goes to the parameters as [`StageReads::with`] reads them. Either way each read that goes to Parameter Store
    /// writes one `stageValuesFrom` line. The tries, the clock and the writer of the lines are the caller's.
    pub fn of_stage(
        inner: AgentCoreSessions,
        deployed: Option<StageDeployed>,
        item: DynamoLockItem,
        tries: Tries,
        clock: impl Fn() -> Instant + Send + Sync + 'static,
        log: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        let mut reads = Self::with(inner, tries, clock, log);
        reads.deployed = deployed.map(|values| Deployed { values, item });
        reads.counts_parameter_reads = true;
        reads
    }

    /// The `stageValuesFrom` line of a read that goes to Parameter Store, under [`StageReads::of_stage`].
    fn count_parameter_read(&self, read: &str) {
        if self.counts_parameter_reads {
            (self.log)(&from_parameter_store(read));
        }
    }

    /// Issue 1436: one read of the lock item, tried by [`Tries`] as the SSM reads are: again after `StoreError::Unavailable` (a throttle, a fault,
    /// no answer, a credential or clock failure, an item that holds no lock this function can judge), at once for anything else. A read tried more
    /// than once writes control-api's line of the item (`stageRead` `deploy-lock-item`).
    async fn tried_item(&self, item: &DynamoLockItem) -> Result<Option<DeployLock>, StoreError> {
        let first = (self.clock)();
        let mut tries = 0u32;
        loop {
            tries += 1;
            let read = item.read().await;
            let pause = (matches!(read, Err(StoreError::Unavailable(_)))
                && tries < self.tries.tries)
                .then(|| jittered(ceiling(&self.tries, tries)))
                .filter(|pause| {
                    (self.clock)().saturating_duration_since(first) + *pause < self.tries.bound
                });
            let Some(pause) = pause else {
                if tries > 1 {
                    let outcome = match &read {
                        Ok(_) => "answered",
                        Err(StoreError::Unavailable(_)) => "unavailable",
                        Err(_) => "refused",
                    };
                    let line = serde_json::json!({
                        "diagnostic": format!("the deploy lock item read of run-session was tried {tries} times: {outcome}"),
                        "stageRead": LOCK_ITEM_READ,
                        "stageReadStore": "dynamodb",
                        "stageReadTries": tries,
                        "stageReadOutcome": outcome,
                    });
                    (self.log)(&line.to_string());
                }
                return read;
            };
            tokio::time::sleep(pause).await;
        }
    }

    /// Issue 1436: the lock as the item holds it: no item is no lock, a table that does not exist the stage's own setup (`Unreadable`, which leaves
    /// the stage open as a refused parameter read does), any other failure after the tries `Unavailable`.
    async fn lock_of_item(&self, item: &DynamoLockItem) -> Res<StageLock> {
        match self.tried_item(item).await {
            Ok(None) => Ok(StageLock::Absent),
            Ok(Some(lock)) => Ok(StageLock::Held(lock)),
            Err(StoreError::NotSetUp(why)) => Ok(StageLock::Unreadable(why)),
            Err(e) => Err(RunSessionError::Unavailable(e.to_string())),
        }
    }

    /// The adapter this wraps.
    pub fn inner(&self) -> &AgentCoreSessions {
        &self.inner
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        // A panic while the lock was held leaves values that were whole when they were stored.
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One GetParameter of `name`, tried by [`Tries`]: again after a failure that may pass, answered at once for anything else. A read tried
    /// more than once writes its line.
    async fn tried(&self, p: &RuntimeParameter, name: &str) -> SsmRead {
        let first = (self.clock)();
        let mut tries = 0u32;
        loop {
            tries += 1;
            let read = get_parameter(&p.client, name).await;
            let pause = (may_pass(&read) && tries < self.tries.tries)
                .then(|| jittered(ceiling(&self.tries, tries)))
                .filter(|pause| {
                    (self.clock)().saturating_duration_since(first) + *pause < self.tries.bound
                });
            let Some(pause) = pause else {
                if tries > 1 {
                    self.said(name, tries, &read);
                }
                return read;
            };
            tokio::time::sleep(pause).await;
        }
    }

    fn said(&self, name: &str, tries: u32, read: &SsmRead) {
        let outcome = match read {
            Ok(_) => "answered",
            Err(_) if may_pass(read) => "unavailable",
            Err(_) => "refused",
        };
        let short = short_name(name);
        let line = serde_json::json!({
            "diagnostic": format!("the Parameter Store read {short} of run-session was tried {tries} times: {outcome}"),
            "ssmRead": short,
            "ssmReadTries": tries,
            "ssmReadOutcome": outcome,
        });
        (self.log)(&line.to_string());
    }

    /// A runtime ARN, kept for [`DEPLOYMENT_KEEP`] while no deploy is at work. Issue 1436: with the function's variable, the ARN it holds, with no
    /// call and nothing kept, unless the last look at the lock found a deploy at work: that deploy may replace the runtime before it writes the
    /// variable again, so the ARN is then read from its parameter, as on a stage without the variable.
    async fn arn(&self, which: Arn, p: &RuntimeParameter, what: &str) -> Res<String> {
        if let Some(d) = self.deployed.as_ref().filter(|_| !self.kept().locked) {
            let value = match which {
                Arn::Runtime => &d.values.runtime_arn,
                Arn::Instances => &d.values.instances_runtime_arn,
            };
            return runtime_arn_from(value.as_deref(), &p.name, what);
        }
        let now = (self.clock)();
        {
            let mut kept = self.kept();
            let locked = kept.locked;
            if let Some((at, arn)) = kept.arn(which)
                && !locked
                && now.saturating_duration_since(*at) < DEPLOYMENT_KEEP
            {
                return Ok(arn.clone());
            }
        }
        self.count_parameter_read(match which {
            Arn::Runtime => "runtime-arn",
            Arn::Instances => "instances-runtime-arn",
        });
        let arn = runtime_arn_of(self.tried(p, &p.name).await, &p.name, what)?;
        let mut kept = self.kept();
        if !kept.locked {
            *kept.arn(which) = Some((now, arn.clone()));
        }
        Ok(arn)
    }
}

impl Sessions for StageReads {
    async fn runtime_arn(&self) -> Res<Option<String>> {
        match &self.inner.runtime_parameter {
            None => Ok(None),
            Some(p) => self
                .arn(Arn::Runtime, p, RUNTIME_NOT_DEPLOYED)
                .await
                .map(Some),
        }
    }

    async fn instances_runtime_arn(&self) -> Res<Option<String>> {
        match &self.inner.instances_parameter {
            None => Ok(None),
            Some(p) => self
                .arn(Arn::Instances, p, INSTANCES_NOT_DEPLOYED)
                .await
                .map(Some),
        }
    }

    async fn capacity_provider_id(&self) -> Res<Option<String>> {
        // Tried again, never kept: an Instances session reads it each time it starts.
        match &self.inner.capacity_provider_parameter {
            None => Ok(None),
            // Issue 1436: the id the function's variable holds, with no call, unless the last look at the lock found a deploy at work, which may
            // replace the provider before it writes the variable again: a session is ended against the provider that started it.
            Some(p) if self.deployed.is_some() && !self.kept().locked => capacity_provider_from(
                self.deployed
                    .as_ref()
                    .and_then(|d| d.values.capacity_provider.as_deref()),
                &p.name,
            )
            .map(Some),
            Some(p) => {
                self.count_parameter_read("capacity-provider");
                capacity_provider_of(self.tried(p, &p.name).await, &p.name).map(Some)
            }
        }
    }

    async fn deploy_lock(&self) -> Res<StageLock> {
        let Some(p) = &self.inner.deploy_lock_parameter else {
            return Ok(StageLock::Absent);
        };
        let now = (self.clock)();
        if let Some((at, lock)) = &self.kept().lock
            && now.saturating_duration_since(*at) < LOCK_KEEP
        {
            return Ok(lock.clone());
        }
        // Issue 1436: with the function's variable, the lock is the item of the harness table; without it, the parameter.
        let lock = match &self.deployed {
            Some(d) => self.lock_of_item(&d.item).await?,
            None => {
                self.count_parameter_read("deploy-lock");
                lock_of(self.tried(p, &p.name).await)?
            }
        };
        let mut kept = self.kept();
        match &lock {
            // The stage's own setup refuses the read: not kept, and what the last look found stands.
            StageLock::Unreadable(_) => return Ok(lock),
            StageLock::Held(l) => {
                kept.locked = control_api::admission::a_deploy_is_at_work(l, now_epoch_s());
            }
            StageLock::Absent => kept.locked = false,
        }
        if kept.locked {
            // A deploy at work may write the values kept so far: they are dropped and read again while its lock is seen.
            kept.runtime = None;
            kept.instances = None;
            kept.protocols.clear();
        }
        kept.lock = Some((now, lock.clone()));
        Ok(lock)
    }

    async fn start_run(&self, machine_arn: &str, name: &str, input: &serde_json::Value) -> Res<()> {
        self.inner.start_run(machine_arn, name, input).await
    }

    async fn start_hold(
        &self,
        machine_arn: &str,
        name: &str,
        input: &serde_json::Value,
    ) -> Res<()> {
        self.inner.start_hold(machine_arn, name, input).await
    }

    async fn image_protocol(&self, instances: bool, version: &str) -> Res<Option<String>> {
        let Some((p, name)) = self.inner.protocol_source(instances, version) else {
            return Ok(None);
        };
        // Issue 1436: the protocol of a version the function's variable names, with no call; any other version is read from its parameter.
        if let Some(held) = self
            .deployed
            .as_ref()
            .and_then(|d| d.values.protocols.get(&name))
        {
            return Ok(protocol_in(Some(held.clone())));
        }
        {
            let kept = self.kept();
            if let Some(protocol) = kept.protocols.get(&name)
                && !kept.locked
            {
                return Ok(Some(protocol.clone()));
            }
        }
        self.count_parameter_read("image-protocol");
        let protocol = protocol_of(self.tried(p, &name).await)?;
        let mut kept = self.kept();
        if let Some(v) = &protocol
            && !kept.locked
        {
            kept.protocols.insert(name, v.clone());
        }
        Ok(protocol)
    }

    async fn endpoint(&self, runtime_arn: &str, name: &str) -> Res<Option<EndpointState>> {
        self.inner.endpoint(runtime_arn, name).await
    }

    async fn invoke(
        &self,
        runtime_arn: &str,
        qualifier: &str,
        session_id: &str,
        body: &[u8],
    ) -> Res<Vec<u8>> {
        self.inner
            .invoke(runtime_arn, qualifier, session_id, body)
            .await
    }

    async fn stop(&self, runtime_arn: &str, qualifier: &str, session_id: &str) -> Res<bool> {
        self.inner.stop(runtime_arn, qualifier, session_id).await
    }

    async fn delete_provider_session(
        &self,
        capacity_provider_id: &str,
        session_id: &str,
    ) -> Res<bool> {
        self.inner
            .delete_provider_session(capacity_provider_id, session_id)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The quoted words of the list `const <name>: [&str; N] = [ ... ];` of a Rust source.
    fn list_of(source: &str, name: &str) -> Vec<String> {
        let head = format!("const {name}: [&str; ");
        let start = source
            .find(&head)
            .unwrap_or_else(|| panic!("no list {name}"));
        let body = &source[start..];
        let body = &body[..body
            .find("];")
            .unwrap_or_else(|| panic!("{name} has no end"))];
        body.split('"')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn d1429fix_the_code_lists_are_control_apis() {
        // control-api keeps its lists private (`control_api::aws`); these copies must answer the same codes as may pass on a retry.
        let control_api = include_str!("../../control-api/src/aws.rs");
        let here = include_str!("stage_reads.rs");
        for (name, ours) in [
            ("THROTTLE_CODES", &THROTTLE_CODES[..]),
            ("CREDENTIAL_CODES", &CREDENTIAL_CODES[..]),
        ] {
            let theirs = list_of(control_api, name);
            assert!(
                !theirs.is_empty(),
                "{name}: the reader finds control-api's list"
            );
            assert_eq!(
                list_of(here, name),
                ours,
                "{name}: the reader reads this file as the compiler does"
            );
            assert_eq!(theirs, ours, "{name} is control-api's list");
        }
    }

    #[test]
    fn i1429_the_ceiling_doubles_up_to_its_highest_and_a_pause_stays_under_it() {
        let t = Tries::STANDARD;
        let ceilings: Vec<u128> = (1..t.tries).map(|n| ceiling(&t, n).as_millis()).collect();
        assert_eq!(ceilings, [100, 200, 400, 800, 1_600]);
        assert!(ceilings.iter().sum::<u128>() < t.bound.as_millis());
        assert_eq!(ceiling(&t, 40), t.max_pause);
        let draws: Vec<Duration> = (0..200)
            .map(|_| jittered(Duration::from_millis(400)))
            .collect();
        assert!(draws.iter().all(|d| *d <= Duration::from_millis(400)));
        assert!(
            draws.iter().any(|d| *d != draws[0]),
            "the pauses are spread"
        );
        assert_eq!(jittered(Duration::ZERO), Duration::ZERO);
    }

    #[test]
    fn i1429_a_ceiling_too_long_to_draw_a_pause_from_is_the_pause_itself() {
        assert_eq!(jittered(Duration::MAX), Duration::MAX);
        let at_the_edge = Duration::from_nanos(u64::MAX);
        assert_eq!(jittered(at_the_edge), at_the_edge);
        let under = Duration::from_nanos(u64::MAX - 1);
        assert!(jittered(under) <= under);
    }

    #[test]
    fn i1429_the_log_line_names_a_parameter_without_its_stage_prefix() {
        assert_eq!(short_name("/hamh/direct/deploy-lock"), "deploy-lock");
        assert_eq!(
            short_name("/hamh/direct/worker-python-protocol/v7"),
            "worker-python-protocol/v7"
        );
        assert_eq!(short_name("/hamh/direct/"), "/hamh/direct/");
        assert_eq!(short_name("/hamh/direct"), "/hamh/direct");
        assert_eq!(short_name("/other/name"), "/other/name");
    }
}
