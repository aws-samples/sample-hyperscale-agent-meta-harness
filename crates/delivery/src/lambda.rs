//! Lambda glue shared by the three binaries: configuration from the function environment, the
//! AWS-backed handler objects, the error kind as `errorType`, input parsing, and one JSON log line
//! per invocation that names the function, operation, run and outcome (plus the reason of a
//! refusal or failure), never the body.

use crate::aws::{CodeCommitApi, CodeCommitRemotes, DynamoTable, S3Blobs};
use crate::codecommit_reads::CodeCommitReads;
use crate::error::DeliveryError;
use crate::gateway::{CodeCommit, Gateway, GatewayRequest, Remotes};
use crate::git::Git;
use crate::packager::{PackageRequest, Packager};
use crate::ports::{Allowlist, Artifacts, Blobs, FollowUpIntents};
use crate::repo_names::RepoNames;
use crate::rewrite::{RepairHistory, SETTING as SECRET_REPAIR_SETTING};
use crate::validator::{Gitleaks, SecretScanner, ValidateRequest, Validator};
use aws_config::{BehaviorVersion, Region, SdkConfig};
use aws_error_text::client;
use harness_protocol::target::E2E_REGION;
use lambda_runtime::{Diagnostic, LambdaEvent, service_fn};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::future::Future;
use std::path::PathBuf;

/// The function environment the CDK stack sets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub bucket: String,
    pub table: String,
    /// `live`, `drill` or `direct`.
    pub stage: String,
    /// The stage's owner (`HAMH_OWNER`): 1 to 64 letters, digits or `+ = . @ _ -`. It is the `owner` tag of the repositories the gateway creates.
    pub owner: String,
    /// The stage's repository-name rule (`HAMH_REPO_NAMES`, optional, comma separated; default `hamh-e2e-*`).
    pub repo_names: RepoNames,
    /// Issue 1413: the seconds a `push-pr` call may pause for a throttled CreatePullRequest (`HAMH_DELIVERY_THROTTLE_WAIT_S`,
    /// optional, 0 to 899; default 480); the push is tried again by `git_tries` alone (issue 1430).
    pub throttle: crate::throttle::ThrottleWait,
    pub git_bin: PathBuf,
    pub gitleaks_bin: PathBuf,
    /// Parent of the per-invocation scratch directories (Lambda: `/tmp`).
    pub work_root: PathBuf,
    /// Issue 1340: `HAMH_SECRET_REPAIR_HISTORY`, what a delivery after a secret repair does with the run's commits (unset: `keep`).
    pub secret_repair_history: RepairHistory,
}

/// The rule of the `owner` of an account-file entry (infra/lib/owner.ts, scripts/lib/aws_target.py): a tag value, no path, no pattern, no ARN.
fn owner_ok(owner: &str) -> bool {
    (1..=64).contains(&owner.len())
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+=.@_-".contains(&b))
}

impl Config {
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Config, String> {
        let need = |k: &str| get(k).ok_or_else(|| format!("missing environment variable {k}"));
        let stage = need("HAMH_STAGE")?;
        // Issue 1168: the stage name is a setting; `live` and `drill`, the stages of the multi-agent line, stay accepted here. A reserved word is
        // refused with the sentence that names it (issue 1168 review).
        if let Some(why) = harness_protocol::accounts::stage_name_refusal(&stage) {
            return Err(format!("HAMH_STAGE={stage:?} is not a stage name: {why}"));
        }
        if !matches!(stage.as_str(), "live" | "drill")
            && !harness_protocol::accounts::is_deployable_stage_name(&stage)
        {
            return Err(format!(
                "HAMH_STAGE must be live, drill, direct or another stage name (a lowercase letter and at most 10 lowercase letters or digits), got {stage:?}"
            ));
        }
        let owner = need("HAMH_OWNER")?;
        if !owner_ok(&owner) {
            return Err(format!(
                "HAMH_OWNER must be 1 to 64 letters, digits or + = . @ _ -, got {owner:?}"
            ));
        }
        let repo_names = RepoNames::from_lookup(&get)?;
        let throttle = crate::throttle::ThrottleWait::from_lookup(&get)?;
        let secret_repair_history =
            RepairHistory::from_setting(get(SECRET_REPAIR_SETTING).as_deref())?;
        Ok(Config {
            bucket: need("BUCKET_NAME")?,
            table: need("TABLE_NAME")?,
            stage,
            owner,
            repo_names,
            throttle,
            git_bin: get("GIT_BIN").map_or_else(|| PathBuf::from("git"), PathBuf::from),
            gitleaks_bin: get("GITLEAKS_BIN")
                .map_or_else(|| PathBuf::from("gitleaks"), PathBuf::from),
            work_root: get("WORK_ROOT")
                // nosemgrep: temp-dir -- default work root when the work root setting is unset, the image sets /tmp/delivery, the Lambda sandbox /tmp is the only writable path and holds only the scratch data of this function
                .map_or_else(|| std::env::temp_dir().join("delivery"), PathBuf::from),
            secret_repair_history,
        })
    }

    pub fn from_env() -> Result<Config, String> {
        Config::from_lookup(|k| std::env::var(k).ok())
    }

    /// `HOME` for git and gitleaks, created on first use.
    pub fn home(&self) -> Result<PathBuf, DeliveryError> {
        let h = self.work_root.join("home");
        std::fs::create_dir_all(&h)?;
        Ok(h)
    }
}

pub fn diagnostic(e: &DeliveryError) -> Diagnostic {
    Diagnostic {
        error_type: e.error_type().into(),
        error_message: e.to_string(),
    }
}

pub fn parse<T: DeserializeOwned>(input: Value) -> Result<T, DeliveryError> {
    serde_json::from_value(input).map_err(|e| DeliveryError::invalid(e.to_string()))
}

pub fn invocation_line(
    function: &str,
    input: &Value,
    result: &Result<Value, DeliveryError>,
) -> String {
    let field = |k: &str| input.get(k).and_then(Value::as_str).map(str::to_string);
    let mut line = json!({
        "function": function,
        "operation": field("operation"),
        "runId": field("runId"),
        "outcome": match result {
            Ok(_) => "ok",
            Err(e) => e.error_type(),
        },
    });
    if let Err(e) = result {
        line["reason"] = Value::String(e.to_string());
    }
    line.to_string()
}

/// Runs the Lambda loop: each event's payload goes to `handler`, its error becomes a Diagnostic.
pub async fn serve<F, Fut>(function: &'static str, handler: F) -> Result<(), lambda_runtime::Error>
where
    F: Fn(Value) -> Fut,
    Fut: Future<Output = Result<Value, DeliveryError>>,
{
    let handler = &handler;
    serve_by(function, move |input, _| handler(input)).await
}

/// [`serve`] for a handler that also reads the deadline of the invocation (issue 1340), from the Lambda context.
pub async fn serve_by<F, Fut>(
    function: &'static str,
    handler: F,
) -> Result<(), lambda_runtime::Error>
where
    F: Fn(Value, std::time::SystemTime) -> Fut,
    Fut: Future<Output = Result<Value, DeliveryError>>,
{
    let handler = &handler;
    lambda_runtime::run(service_fn(move |event: LambdaEvent<Value>| async move {
        let deadline = event.context.deadline();
        let input = event.payload;
        let result = handler(input.clone(), deadline).await;
        println!("{}", invocation_line(function, &input, &result));
        result.map_err(|e| diagnostic(&e))
    }))
    .await
}

/// [`serve`] for a handler that also takes the invocation's deadline (the Lambda context's `deadline`, Unix milliseconds); the repo-gateway
/// uses it so a throttled `push-pr` step is never tried past the function's timeout (issue 1413).
pub async fn serve_with_deadline<F, Fut>(
    function: &'static str,
    handler: F,
) -> Result<(), lambda_runtime::Error>
where
    F: Fn(Value, u64) -> Fut,
    Fut: Future<Output = Result<Value, DeliveryError>>,
{
    let handler = &handler;
    lambda_runtime::run(service_fn(move |event: LambdaEvent<Value>| async move {
        let input = event.payload;
        let result = handler(input.clone(), event.context.deadline).await;
        println!("{}", invocation_line(function, &input, &result));
        result.map_err(|e| diagnostic(&e))
    }))
    .await
}

/// Unix seconds now.
pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The SDK configuration of every delivery function: the E2E Region, whatever Region the function
/// runs in, so the repository ARN checks and the git endpoint agree.
pub async fn load_aws() -> SdkConfig {
    aws_config::defaults(BehaviorVersion::latest())
        .region(Region::new(E2E_REGION))
        .retry_config(aws_error_text::retry())
        .load()
        .await
}

/// The gateway of the Lambda: its CodeCommit GetRepository reads are tried again inside the call (issue 1395, `codecommit_reads`).
pub type AwsGateway =
    Gateway<CodeCommitReads<CodeCommitApi>, DynamoTable, S3Blobs, CodeCommitRemotes>;
pub type AwsValidator = Validator<S3Blobs, Gitleaks>;
pub type AwsPackager = Packager<S3Blobs, DynamoTable>;

fn blobs(cfg: &Config, aws: &SdkConfig) -> S3Blobs {
    S3Blobs {
        client: client!(aws_sdk_s3, aws),
        bucket: cfg.bucket.clone(),
    }
}

fn table(cfg: &Config, aws: &SdkConfig) -> DynamoTable {
    DynamoTable {
        client: client!(aws_sdk_dynamodb, aws),
        table: cfg.table.clone(),
    }
}

pub fn gateway(cfg: &Config, aws: &SdkConfig) -> Result<AwsGateway, DeliveryError> {
    let credentials = aws
        .credentials_provider()
        .ok_or_else(|| DeliveryError::unavailable("no AWS credentials provider"))?;
    Ok(Gateway {
        codecommit: CodeCommitReads::new(CodeCommitApi {
            client: client!(aws_sdk_codecommit, aws),
        }),
        allowlist: table(cfg, aws),
        blobs: blobs(cfg, aws),
        remotes: CodeCommitRemotes {
            credentials,
            region: E2E_REGION.into(),
            clock: now_unix,
        },
        git: Git::new(&cfg.git_bin, cfg.home()?),
        stage: cfg.stage.clone(),
        owner: cfg.owner.clone(),
        repo_names: cfg.repo_names.clone(),
        throttle: cfg.throttle.clone(),
        bucket: cfg.bucket.clone(),
        work_root: cfg.work_root.clone(),
        gitleaks_bin: cfg.gitleaks_bin.clone(),
        clock: now_unix,
    })
}

pub fn validator(cfg: &Config, aws: &SdkConfig) -> Result<AwsValidator, DeliveryError> {
    let home = cfg.home()?;
    Ok(Validator {
        blobs: blobs(cfg, aws),
        scanner: Gitleaks {
            bin: cfg.gitleaks_bin.clone(),
            home: home.clone(),
        },
        git: Git::new(&cfg.git_bin, home),
        bucket: cfg.bucket.clone(),
        work_root: cfg.work_root.clone(),
        secret_repair_history: cfg.secret_repair_history,
    })
}

pub fn packager(cfg: &Config, aws: &SdkConfig) -> Result<AwsPackager, DeliveryError> {
    Ok(Packager {
        blobs: blobs(cfg, aws),
        artifacts: table(cfg, aws),
        git: Git::new(&cfg.git_bin, cfg.home()?),
        bucket: cfg.bucket.clone(),
        work_root: cfg.work_root.clone(),
        gitleaks_bin: cfg.gitleaks_bin.clone(),
    })
}

fn to_value<T: serde::Serialize>(v: &T) -> Result<Value, DeliveryError> {
    serde_json::to_value(v).map_err(|e| DeliveryError::unavailable(e.to_string()))
}

/// One `repo-gateway` event: the input names the operation.
pub async fn gateway_event<C: CodeCommit, A: Allowlist + FollowUpIntents, B: Blobs, R: Remotes>(
    gw: &Gateway<C, A, B, R>,
    input: Value,
) -> Result<Value, DeliveryError> {
    let req: GatewayRequest = parse(input)?;
    gw.handle(req).await
}

/// [`gateway_event`] for an invocation that ends at `deadline_ms` (Unix milliseconds): `push-pr` makes no try of a throttled
/// CreatePullRequest that would end past it (issue 1413).
pub async fn gateway_event_by<
    C: CodeCommit,
    A: Allowlist + FollowUpIntents,
    B: Blobs,
    R: Remotes,
>(
    gw: &Gateway<C, A, B, R>,
    input: Value,
    deadline_ms: u64,
) -> Result<Value, DeliveryError> {
    let req: GatewayRequest = parse(input)?;
    gw.handle_by(req, deadline_ms).await
}

/// One `bundle-validator` event: a `ValidateRequest`, answered with the `ValidateOutput`.
pub async fn validator_event<B: Blobs, S: SecretScanner>(
    v: &Validator<B, S>,
    input: Value,
) -> Result<Value, DeliveryError> {
    validator_event_by(v, input, None).await
}

/// [`validator_event`] with the deadline of the invocation (issue 1340: the Lambda context's), which the validation after a secret
/// repair reads.
pub async fn validator_event_by<B: Blobs, S: SecretScanner>(
    v: &Validator<B, S>,
    input: Value,
    deadline: Option<std::time::SystemTime>,
) -> Result<Value, DeliveryError> {
    let req: ValidateRequest = parse(input)?;
    // Boxed, as the gateway's operations: the future nests past the layout query depth.
    to_value(&Box::pin(v.validate_by(&req, deadline)).await?)
}

/// One `packager` event: a `PackageRequest`, answered with the `delivery.ready` payload and, for a delivery from a saved copy of the
/// work tree, the member `copyDiffers` beside it.
pub async fn packager_event<B: Blobs, T: Artifacts>(
    p: &Packager<B, T>,
    input: Value,
) -> Result<Value, DeliveryError> {
    let req: PackageRequest = parse(input)?;
    to_value(&Box::pin(p.package_all(&req)).await?)
}
