//! The start of the control-api function (issue 1329, part c): what `main.rs` builds from the function's environment, in a function a test
//! calls in-process.
//!
//! [`start_reads`] parses the deploy's variable `HAMH_STAGE_DEPLOYED` once ([`StageDeployed::from_lookup`]), writes the one start line when
//! the variable is missing or is no value, and builds the execution client of the Lambda, `StageReads` over [`StageValues`] over the Step
//! Functions/SSM adapter, with the lock item reader of the stage's harness table, and the store of the version header ([`StageLabel`] over
//! the SSM read of the release label). The two share the one parsed value, so the header and the start's reads take their values from the
//! same place. `main.rs` passes the shared AWS configuration, the environment and standard output, and keeps only the rest of [`Deps`].
//!
//! [`Deps`]: crate::handler::Deps

use crate::aws::{RepoGatewayReader, RunSessionHelper, SfnExecution, SsmReleaseLabel};
use crate::stage_reads::StageReads;
use crate::stage_values::{DynamoLockItem, StageDeployed, StageLabel, StageValues};
use aws_error_text::client;

/// The execution client of the Lambda.
pub type LambdaExecution = StageReads<StageValues<SfnExecution, DynamoLockItem>>;
/// The store of the Lambda's version header.
pub type LambdaLabel = StageLabel<SsmReleaseLabel>;

/// The reads of the stage that a container builds once at its start.
#[derive(Debug)]
pub struct StartReads {
    /// The execution client of the run routes.
    pub execution: LambdaExecution,
    /// The store of the version header (`crate::version::ReleaseLabel::new` takes it).
    pub label: LambdaLabel,
    /// Whether the deploy's variable held a value: the start reads no Parameter Store while it does.
    pub from_variable: bool,
}

/// A variable of the environment that the function cannot start without.
pub fn required(lookup: &impl Fn(&str) -> Option<String>, name: &str) -> Result<String, String> {
    lookup(name).ok_or_else(|| format!("missing environment variable {name}"))
}

/// The reads of the stage from the shared configuration `config` and the function's environment `lookup`: `RUN_STATE_MACHINE_ARN`,
/// `DEPLOYMENT_PARAMETER_PREFIX`, `TABLE_NAME` (each required), `HAMH_STAGE_DEPLOYED`, `RUN_SESSION_FUNCTION` and `REPO_GATEWAY_FUNCTION` (optional). The one start line
/// (`StageDeployed::from_lookup`) goes to `log`; the lines of the reads themselves go to standard output, as the Lambda writes them.
pub fn start_reads(
    config: &aws_config::SdkConfig,
    lookup: impl Fn(&str) -> Option<String>,
    log: impl Fn(&str),
) -> Result<StartReads, String> {
    let (deployed, note) = StageDeployed::from_lookup(&lookup);
    if let Some(note) = note {
        log(&note);
    }
    let prefix = required(&lookup, "DEPLOYMENT_PARAMETER_PREFIX")?;
    let table = required(&lookup, "TABLE_NAME")?;
    let inner = SfnExecution {
        client: client!(aws_sdk_sfn, config),
        state_machine_arn: required(&lookup, "RUN_STATE_MACHINE_ARN")?,
        // One attempt per call, so `StageReads` alone decides the tries of the start's Parameter Store reads.
        ssm: crate::stage_reads::ssm_client(config),
        // Issue 1212: the quota read of a run's model; each call names the row's Region.
        quotas: client!(aws_sdk_servicequotas, config),
        // Issue 1283: the measured use of each model's quota; each call names the row's Region.
        metrics: Some(client!(aws_sdk_cloudwatch, config)),
        deployment_prefix: prefix.clone(),
        helper: RunSessionHelper::from_lookup(config, &lookup),
        // Issue 1336: the repo-gateway of the start check's base read, when REPO_GATEWAY_FUNCTION names it.
        gateway: RepoGatewayReader::from_lookup(config, &lookup),
    };
    let item = DynamoLockItem {
        // One attempt per call, as the SSM client of the reads above.
        client: crate::stage_values::dynamodb_client(config),
        table,
    };
    let from_variable = deployed.is_some();
    let execution = StageReads::of_stage_values(StageValues::new(inner, deployed.clone(), item));
    let label = StageLabel::new(
        deployed,
        SsmReleaseLabel {
            client: client!(aws_sdk_ssm, config),
            prefix,
        },
    );
    Ok(StartReads {
        execution,
        label,
        from_variable,
    })
}
