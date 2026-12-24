//! The stage's values of a run start without Parameter Store (issue 1329, part c).
//!
//! A start reads the values that change only at a deploy (the deployment digest, the source tree and the release label of
//! [`Execution::deployment`], and the Instances answer of [`Execution::instances_available`]) and the deploy lock
//! ([`Execution::deploy_lock`]). Parameter Store's read throughput is shared by the account and Region, and every new container of the function
//! read the lock at least once, so a burst of a few hundred starts lost some to throttles even with the tries of `stage_reads`. [`StageValues`]
//! sits between [`crate::stage_reads::StageReads`] and the Step Functions/SSM adapter and takes these reads off Parameter Store:
//!
//! - The deploy-only values come from the function's variable [`STAGE_DEPLOYED_VARIABLE`] (`HAMH_STAGE_DEPLOYED`), compact JSON
//!   `{"v":1,"digest":...,"sourceTree":...,"label":...,"instances":true|false}` that the deploy writes (`control_environment` of
//!   `scripts/lib/deploy.py`, at step 7, at the end of `--relabel` and after the label lowering) from the parameters `deployment-digest`,
//!   `deployed-source-tree`, `release-version` and the Instances runtime parameter, which stay their record for setup and doctor. The function
//!   parses it once at container start ([`StageDeployed::from_lookup`]); a value that is missing, does not parse, or has a member of the wrong
//!   type is no value, and one line says so at start.
//! - While the variable is there, the deploy lock is the item [`LOCK_ITEM_PK`] / [`LOCK_ITEM_SK`] of the stage's harness table, read with one
//!   GetItem with ConsistentRead ([`DynamoLockItem`]). Setup and the deploy write and remove it wherever they write and remove the lock parameter
//!   (a copy of what SSM holds: its text, the whole seconds of its `LastModifiedDate` and its version), and the parameter stays. The variable is the
//!   gate: only a deploy of this change writes it, and that deploy keeps the item, so the start trusts the item only while the variable is there.
//!   No item is no lock; a table that does not exist is `StoreError::NotSetUp`, on which the admission lets the run start with one line, as it
//!   does for a parameter the role cannot read; every other failure (a throttle, HTTP 5xx, no answer, a credential or clock failure, AccessDenied,
//!   a KMS refusal, a validation error, an item that is not one the scripts write) is `StoreError::Unavailable`, so `StageReads` tries it again
//!   and the start then answers the 503 with its retry words. A lock read that fails never opens the stage.
//! - Without the variable (a stage whose last deploy predates this change, or the minutes after CloudFormation updated the function and before
//!   step 7 wrote the variable again) the three reads go to the inner adapter unchanged, the lock parameter included, and each such call writes one
//!   JSON line `{"stageValuesFrom":"parameter-store","read":"<read>"}`, so a log query counts every Parameter Store read a start still makes. The
//!   version header follows the same rule ([`StageLabel`], read `release-label`). In the steady state the log holds no such line.
//!
//! A container's environment is fixed for its life. The values come right because a configuration update makes Lambda serve new requests from
//! new execution environments, and because a stack update of the function replaces its environment with the template's, which has no such
//! variable: until step 7 writes it again, the start reads the parameters. `StageReads` drops values it kept from the variable while it sees the
//! lock of a deploy at work and asks this module again, which answers from the variable with no call: that is harmless. A deploy tool older than
//! this change writes only the lock parameter, so this function does not see such a tool's lock until that tool's own control stack deploy removes
//! the variable; an older setup or deploy tool against a stage of this release is not supported.

use crate::handler::{DeployLock, DeployedAs, Execution, StoreError};
use crate::version::{LabelParameters, LabelStore};
use aws_sdk_dynamodb::types::AttributeValue;
use harness_protocol::api::v1::PromptHelpResponse;
use serde_json::Value;

/// The variable of the control-api function that holds the stage's deploy-only values. `scripts/lib/deploy.py` holds the same name.
pub const STAGE_DEPLOYED_VARIABLE: &str = "HAMH_STAGE_DEPLOYED";
/// The partition key of the deploy lock item in the stage's harness table; `scripts/lib/deploy.py` and `scripts/setup/runner.sh` hold the same text.
pub const LOCK_ITEM_PK: &str = "STAGE#deploy-lock";
/// The sort key of the deploy lock item.
pub const LOCK_ITEM_SK: &str = "META";
/// The item's copy of the lock parameter's text.
pub const LOCK_TEXT_ATTRIBUTE: &str = "lockText";
/// The whole Unix seconds of the parameter's `LastModifiedDate`: the time SSM set, never the holder's clock.
pub const WRITTEN_ATTRIBUTE: &str = "writtenEpochS";
/// The parameter's `Version` the copy was made from (the scripts write it and judge by it; the start does not read it).
pub const SSM_VERSION_ATTRIBUTE: &str = "ssmVersion";
/// The value of the text's `token` line (the scripts write it and judge by it; the start does not read it).
pub const LOCK_TOKEN_ATTRIBUTE: &str = "lockToken";

/// The one form of the variable that counts: version 1.
const FORM: u64 = 1;

/// What the deploy wrote into [`STAGE_DEPLOYED_VARIABLE`]: each parameter's value, `None` for one that does not exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageDeployed {
    pub digest: Option<String>,
    pub source_tree: Option<String>,
    pub label: Option<String>,
    /// What `SfnExecution::instances_available` answers for the Instances runtime parameter's value.
    pub instances: bool,
}

/// A member that is a string or null: `Some(Some(_))` or `Some(None)`; `None` for a member that is absent or of another type.
fn text_or_null(v: &Value, name: &str) -> Option<Option<String>> {
    match v.get(name)? {
        Value::Null => Some(None),
        Value::String(s) => Some(Some(s.clone())),
        _ => None,
    }
}

impl StageDeployed {
    /// The value of the variable, or `None` when it is no value: not JSON, not an object, `v` other than 1, or a member absent or of the wrong type.
    pub fn parse(text: &str) -> Option<StageDeployed> {
        let v: Value = serde_json::from_str(text).ok()?;
        if v.get("v")?.as_u64()? != FORM {
            return None;
        }
        Some(StageDeployed {
            digest: text_or_null(&v, "digest")?,
            source_tree: text_or_null(&v, "sourceTree")?,
            label: text_or_null(&v, "label")?,
            instances: v.get("instances")?.as_bool()?,
        })
    }

    /// The value at the start of a container, from `lookup` of the environment, and the one JSON line that says the start reads Parameter Store
    /// because the variable is missing or is no value. The line never quotes the value.
    pub fn from_lookup(
        lookup: impl Fn(&str) -> Option<String>,
    ) -> (Option<StageDeployed>, Option<String>) {
        let why = match lookup(STAGE_DEPLOYED_VARIABLE) {
            None => "is not set",
            Some(text) => match StageDeployed::parse(&text) {
                Some(d) => return (Some(d), None),
                None => "is no value of the one form the deploy writes",
            },
        };
        let line = serde_json::json!({
            "diagnostic": format!(
                "{STAGE_DEPLOYED_VARIABLE} {why}, so a run start reads the stage's deployment, Instances runtime and deploy lock from Parameter Store"
            ),
            "stageValuesFrom": "parameter-store",
        });
        (None, Some(line.to_string()))
    }

    fn deployed_as(&self) -> DeployedAs {
        DeployedAs {
            digest: self.digest.clone(),
            source_tree: self.source_tree.clone(),
            label: self.label.clone(),
        }
    }
}

/// The one line of a start's read that goes to Parameter Store because the variable is not there.
fn from_parameter_store(read: &str) -> String {
    serde_json::json!({ "stageValuesFrom": "parameter-store", "read": read }).to_string()
}
/// The read name of the lock item in the lines of `StageReads` (`stageRead`), apart from the SSM reads' `ssmRead`.
pub const LOCK_ITEM_READ: &str = "deploy-lock-item";

/// The reader of the deploy lock item.
pub trait LockItem: Send + Sync {
    /// The lock as the item holds it; `Ok(None)` when there is no item.
    fn read(&self) -> impl Future<Output = Result<Option<DeployLock>, StoreError>> + Send;
}

/// The DynamoDB client of the lock item read: `config` with one attempt per call, so `StageReads` alone decides the tries (as
/// `crate::stage_reads::ssm_client` does for the SSM reads).
pub fn dynamodb_client(config: &aws_config::SdkConfig) -> aws_sdk_dynamodb::Client {
    aws_sdk_dynamodb::Client::from_conf(
        aws_sdk_dynamodb::config::Builder::from(config)
            .retry_config(aws_sdk_dynamodb::config::retry::RetryConfig::disabled())
            .build(),
    )
}

/// The lock item of the stage's harness table, read with one GetItem with ConsistentRead and a projection of its text and time.
#[derive(Clone, Debug)]
pub struct DynamoLockItem {
    pub client: aws_sdk_dynamodb::Client,
    /// The stage's harness table (`TABLE_NAME`).
    pub table: String,
}

/// An item that holds no lock this module can judge: never taken for no lock, so the start answers the 503.
fn not_a_lock(what: &str) -> StoreError {
    StoreError::Unavailable(format!("the deploy lock item {what}"))
}

/// Issue 1465: the words of a failed read of the lock item, issue 1463's short form (`aws_error_text::sdk_error_text`), with the whole text
/// as one `aws-error` line on the function's log (standard output).
fn lock_item_words(
    e: &aws_sdk_dynamodb::error::SdkError<
        aws_sdk_dynamodb::operation::get_item::GetItemError,
        aws_sdk_dynamodb::config::http::HttpResponse,
    >,
) -> String {
    println!(
        "{}",
        aws_error_text::error_line(&aws_error_text::whole_text(e))
    );
    aws_error_text::sdk_error_text(e)
}

impl LockItem for DynamoLockItem {
    async fn read(&self) -> Result<Option<DeployLock>, StoreError> {
        let res = self
            .client
            .get_item()
            .table_name(&self.table)
            .key("PK", AttributeValue::S(LOCK_ITEM_PK.into()))
            .key("SK", AttributeValue::S(LOCK_ITEM_SK.into()))
            .consistent_read(true)
            .projection_expression(format!("{LOCK_TEXT_ATTRIBUTE}, {WRITTEN_ATTRIBUTE}"))
            .send()
            .await;
        let out = match res {
            Ok(out) => out,
            // A table that does not exist: the stage's own setup, as a parameter the role cannot read is. Every other failure (a throttle,
            // a fault, no answer, a credential or clock failure, AccessDenied, a KMS refusal, a validation error) never opens the stage.
            Err(e)
                if e.as_service_error()
                    .is_some_and(|s| s.is_resource_not_found_exception()) =>
            {
                return Err(StoreError::NotSetUp(lock_item_words(&e)));
            }
            Err(e) => return Err(StoreError::Unavailable(lock_item_words(&e))),
        };
        // No Item is no lock. An Item map, even one that holds neither attribute under the projection, is an item at the lock key: without its
        // text it is no lock this module can judge, never taken for no lock.
        let Some(item) = out.item() else {
            return Ok(None);
        };
        let value = match item.get(LOCK_TEXT_ATTRIBUTE) {
            Some(AttributeValue::S(text)) => text.clone(),
            _ => return Err(not_a_lock("has no text")),
        };
        let written_epoch_s = match item.get(WRITTEN_ATTRIBUTE) {
            None => None,
            Some(AttributeValue::N(n)) => Some(
                n.parse::<i64>()
                    .map_err(|_| not_a_lock("names a write time that is no whole number"))?,
            ),
            Some(_) => return Err(not_a_lock("names a write time that is no number")),
        };
        Ok(Some(DeployLock {
            value,
            written_epoch_s,
        }))
    }
}

type Log = Box<dyn Fn(&str) + Send + Sync>;

/// The execution client between `StageReads` and the Step Functions/SSM adapter (see the module): the deploy-only values from the variable and the
/// lock from the item while the variable is there, else the inner adapter's reads with one line per call. Every other call passes through.
pub struct StageValues<E, L> {
    inner: E,
    deployed: Option<StageDeployed>,
    item: L,
    log: Log,
}

impl<E, L> std::fmt::Debug for StageValues<E, L> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StageValues")
            .field("fromVariable", &self.deployed.is_some())
            .finish_non_exhaustive()
    }
}

impl<E: Execution, L: LockItem> StageValues<E, L> {
    /// The values of the Lambda: the lines on standard output.
    pub fn new(inner: E, deployed: Option<StageDeployed>, item: L) -> Self {
        Self::with(inner, deployed, item, |line: &str| println!("{line}"))
    }

    /// The values with the writer of the log lines the caller gives.
    pub fn with(
        inner: E,
        deployed: Option<StageDeployed>,
        item: L,
        log: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        Self {
            inner,
            deployed,
            item,
            log: Box::new(log),
        }
    }

    /// Whether the deploy lock is read from the item: the variable is there.
    pub fn reads_item(&self) -> bool {
        self.deployed.is_some()
    }

    /// The execution client this wraps.
    pub fn inner(&self) -> &E {
        &self.inner
    }
}

impl<E: Execution, L: LockItem> Execution for StageValues<E, L> {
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
        if let Some(d) = &self.deployed {
            return Ok(d.deployed_as());
        }
        (self.log)(&from_parameter_store("deployment"));
        self.inner.deployment().await
    }

    async fn instances_available(&self) -> Result<bool, StoreError> {
        if let Some(d) = &self.deployed {
            return Ok(d.instances);
        }
        (self.log)(&from_parameter_store("instances-runtime"));
        self.inner.instances_available().await
    }

    async fn deploy_lock(&self) -> Result<Option<DeployLock>, StoreError> {
        if self.deployed.is_some() {
            return self.item.read().await;
        }
        (self.log)(&from_parameter_store("deploy-lock"));
        self.inner.deploy_lock().await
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
        // Issue 1391: the protocol a deploy recorded for a pinned runtime version is no value of the deploy's variable; it is read each time.
        self.inner.version_image_protocol(instances, version).await
    }
}

/// The store of the version header (`crate::version::ReleaseLabel`): the label and the source tree from the variable with no call while it is
/// there, else `inner` (the SSM read of the two parameters) with one line per call.
pub struct StageLabel<S> {
    deployed: Option<StageDeployed>,
    inner: S,
    log: Log,
}

impl<S> std::fmt::Debug for StageLabel<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StageLabel")
            .field("fromVariable", &self.deployed.is_some())
            .finish_non_exhaustive()
    }
}

impl<S: LabelStore> StageLabel<S> {
    /// The label store of the Lambda: the lines on standard output.
    pub fn new(deployed: Option<StageDeployed>, inner: S) -> Self {
        Self::with(deployed, inner, |line: &str| println!("{line}"))
    }

    /// The label store with the writer of the log lines the caller gives.
    pub fn with(
        deployed: Option<StageDeployed>,
        inner: S,
        log: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        Self {
            deployed,
            inner,
            log: Box::new(log),
        }
    }
}

impl<S: LabelStore> LabelStore for StageLabel<S> {
    async fn read(&self) -> Result<LabelParameters, String> {
        if let Some(d) = &self.deployed {
            return Ok(LabelParameters {
                label: d.label.clone(),
                tree: d.source_tree.clone(),
            });
        }
        (self.log)(&from_parameter_store("release-label"));
        self.inner.read().await
    }
}
