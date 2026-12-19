//! The wiring of the Lambda (`src/bin/run-session.rs` is only the Lambda runtime around it): the environment the CDK
//! stack sets, the AWS clients built from one `SdkConfig`, and the one place that decides whether the stage mints a
//! package token. Kept in the library so the same code runs under test with a replay HTTP client.

use crate::aws::{
    AgentCoreSessions, CodeArtifactTokens, DynamoStore, KmsTokens, RuntimeParameter, S3Blobs,
};
use crate::lambda::config_from_lookup;
use crate::name_run::Namer;
use crate::ops::Deps;
use crate::ports::PackageTokens;
use crate::stage_reads::{StageReads, Tries};
use crate::stage_values::StageDeployed;
use crate::utility::BedrockConverse;
use control_api::stage_values::DynamoLockItem;
use std::sync::Arc;
use std::time::Instant;
use worker_api::aws::StsMinter;

/// The package index of the stage: a CodeArtifact token minted with the Lambda's own role, or none (the stage has no
/// credentials provider to mint with; a stage without `PACKAGES_DOMAIN` is a [`CodeArtifactTokens`] that mints nothing).
#[derive(Clone, Debug)]
pub enum Packages {
    CodeArtifact(CodeArtifactTokens),
    Off,
}

impl PackageTokens for Packages {
    async fn token(&self, duration_s: u32) -> Result<Option<String>, String> {
        match self {
            Packages::CodeArtifact(t) => t.token(duration_s).await,
            Packages::Off => Ok(None),
        }
    }
}

/// What the Lambda runs on.
/// The sessions adapter is [`AgentCoreSessions`] inside [`StageReads`] (issue 1429), which tries the stage's Parameter Store reads again and
/// keeps them for a short time; on a stage whose deploy wrote the function's variable `HAMH_STAGE_DEPLOYED` it answers them from that value and
/// the harness table's lock item instead (issue 1436, [`StageReads::of_stage`]).
pub type LambdaDeps = Deps<DynamoStore, KmsTokens, StsMinter, StageReads, S3Blobs, Packages>;

fn need(get: &impl Fn(&str) -> Option<String>, name: &str) -> Result<String, String> {
    get(name)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("missing environment variable {name}"))
}

/// Reads the function environment through `get` and builds every client from `config`. It makes no AWS call: every variable is
/// checked first, so a misconfigured function fails at start with the variable's name, and nothing else can fail it. The worker
/// runtime's ARN is not read here; `start-session` reads it through `Sessions::runtime_arn` when a session starts. Reading it at
/// start would make a stage whose runtimes stack had not written the SSM parameter yet kill the function at init (`Runtime.ExitError`),
/// and with it every op, the Blocked state and the reaper, so a failed run would stay `active`.
pub async fn wire(
    config: &aws_config::SdkConfig,
    get: impl Fn(&str) -> Option<String>,
) -> Result<LambdaDeps, String> {
    wire_with(config, get, |line: &str| println!("{line}")).await
}

/// [`wire`] with the writer of the lines of the stage reads the caller gives (the function's own lines go to standard output). Issue 1436: the
/// sessions adapter reads the deploy-only values from the function's variable `HAMH_STAGE_DEPLOYED` and the deploy lock from the harness table item
/// while the variable holds a value, else the parameters (`crate::stage_values`); the start line and each Parameter Store read go to `log`.
pub async fn wire_with(
    config: &aws_config::SdkConfig,
    get: impl Fn(&str) -> Option<String>,
    log: impl Fn(&str) + Send + Sync + 'static,
) -> Result<LambdaDeps, String> {
    let parameter = need(&get, "RUNTIME_ARN_PARAMETER")?;
    let table = need(&get, "TABLE_NAME")?;
    let key_id = need(&get, "DATA_KEY_ARN")?;
    let role_arn = need(&get, "WORKER_SESSION_ROLE_ARN")?;
    let cfg = config_from_lookup(&get, String::new())?;
    let (_, instances) = crate::compute::from_lookup(&get)?;
    // Issue 1429: the SSM clients of the stage reads make one attempt per call, so the tries of `StageReads` never multiply with the SDK's.
    let ssm = control_api::stage_reads::ssm_client(config);
    // Issue 1436: parsed once per container; a value that is missing or of another form writes one line and leaves the reads on the parameters.
    let (deployed, why) = StageDeployed::from_lookup(&get);
    if let Some(line) = why {
        log(&line);
    }
    // The lock item read makes one attempt per call too: `StageReads` decides the tries.
    let item = DynamoLockItem {
        client: control_api::stage_values::dynamodb_client(config),
        table: table.clone(),
    };
    Ok(Deps {
        store: DynamoStore {
            client: aws_sdk_dynamodb::Client::new(config),
            table,
            research_table: get("RESEARCH_TABLE_NAME").filter(|v| !v.is_empty()),
        },
        tokens: KmsTokens {
            client: aws_sdk_kms::Client::new(config),
            key_id,
        },
        minter: StsMinter {
            client: aws_sdk_sts::Client::new(config),
            role_arn,
        },
        sessions: StageReads::of_stage(
            AgentCoreSessions {
                client: aws_sdk_bedrockagentcore::Client::new(config),
                control: aws_sdk_bedrockagentcorecontrol::Client::new(config),
                conflict_base_ms: dispatcher::aws::CONFLICT_BASE_MS,
                runtime_parameter: Some(RuntimeParameter {
                    client: ssm.clone(),
                    name: parameter,
                }),
                instances_parameter: instances.runtime_arn.map(|name| RuntimeParameter {
                    client: ssm.clone(),
                    name,
                }),
                capacity_provider_parameter: instances.capacity_provider.map(|name| {
                    RuntimeParameter {
                        client: ssm.clone(),
                        name,
                    }
                }),
                // The stage's deploy lock, which the hold reads before it starts a held run.
                deploy_lock_parameter: get("DEPLOY_LOCK_PARAMETER").filter(|v| !v.is_empty()).map(
                    |name| RuntimeParameter {
                        client: ssm.clone(),
                        name,
                    },
                ),
                // Issue 1205: the start of a run that waited for a run that has just delivered (`RUN_STATE_MACHINE_ARN`).
                run_machine: Some(aws_sdk_sfn::Client::new(config)),
            },
            deployed,
            item,
            Tries::STANDARD,
            Instant::now,
            log,
        ),
        blobs: S3Blobs {
            client: aws_sdk_s3::Client::new(config),
            bucket: cfg.bucket.clone(),
        },
        packages: CodeArtifactTokens::from_lookup(config, &get)
            .map_or(Packages::Off, Packages::CodeArtifact),
        // The helper calls use the function's own credentials; building the client makes no call.
        namer: config
            .credentials_provider()
            .map_or_else(Namer::off, |credentials| {
                Namer::new(Arc::new(BedrockConverse::new(credentials)))
            }),
        cfg,
    })
}
