//! Lambda entry point for the public `/v1` API (API Gateway REST, AWS_IAM auth).
//! Environment: `TABLE_NAME`, `BUCKET_NAME`, `RUN_STATE_MACHINE_ARN`, `ACCOUNT_ID`, `DEPLOYMENT_PARAMETER_PREFIX`
//! (`/hamh/<stage>`) and `OPERATOR_PRINCIPALS` (comma-separated ARN patterns allowed on `/v1/admin/*`). `HAMH_REPO_NAMES` (optional, comma-separated) is the stage's rule for the
//! CodeCommit repository names an operator may allow; without it the rule is the default `hamh-e2e-*`. `HAMH_DEFAULT_MODEL` (optional) is the stage's
//! own default model (a selectable `id`; a wrong value stops the start). `HAMH_DEFAULT_ENGINE` (optional) is the stage's own default engine (an
//! engine id; a wrong value stops the start). `HAMH_OPENCODE_DEFAULT_MODEL` (optional) is the stage's own default model for the second engine
//! (`ham_core::engines::OPENCODE_WIRE`; the `id` of a selectable row of it; a wrong value stops the start). `RUN_SESSION_FUNCTION` (optional) names the function that prompt help
//! invokes; without it the route `POST /v1/prompt-help` answers `off`.
//! The version every answer reports is the release label of the stage when it holds one for the source tree it runs, else the
//! version compiled in; `lambda::serve` is the whole path of a request, and this file only builds what it needs. The execution client is the
//! Step Functions/SSM adapter behind `stage_reads::StageReads` (issue 1329): the start's Parameter Store reads tried again and kept briefly.

use control_api::aws::SsmReleaseLabel;
use control_api::aws::{DynamoStore, RunSessionHelper, S3Blobs, SfnExecution};
use control_api::handler::Deps;
use control_api::lambda::{operators_setting, serve};
use control_api::repo_names::RepoNames;
use control_api::stage_reads::StageReads;
use control_api::version::ReleaseLabel;
use lambda_http::{Error, Request, service_fn};

fn env(name: &str) -> Result<String, Error> {
    std::env::var(name).map_err(|_| Error::from(format!("missing environment variable {name}")))
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    let config = aws_config::load_from_env().await;
    let deps = Deps {
        store: DynamoStore {
            client: aws_sdk_dynamodb::Client::new(&config),
            table: env("TABLE_NAME")?,
        },
        blobs: S3Blobs {
            client: aws_sdk_s3::Client::new(&config),
            bucket: env("BUCKET_NAME")?,
            credentials: config.credentials_provider(),
        },
        // Issue 1329: the start's Parameter Store reads are tried again with jittered backoff and kept briefly (`stage_reads`); the SSM client of
        // those reads makes one attempt per call, so `StageReads` alone decides the tries.
        execution: StageReads::new(SfnExecution {
            client: aws_sdk_sfn::Client::new(&config),
            state_machine_arn: env("RUN_STATE_MACHINE_ARN")?,
            ssm: control_api::stage_reads::ssm_client(&config),
            // Issue 1212: the quota read of a run's model; each call names the row's Region.
            quotas: aws_sdk_servicequotas::Client::new(&config),
            // Issue 1283: the measured use of each model's quota; each call names the row's Region.
            metrics: Some(aws_sdk_cloudwatch::Client::new(&config)),
            deployment_prefix: env("DEPLOYMENT_PARAMETER_PREFIX")?,
            helper: RunSessionHelper::from_lookup(&config, |k| std::env::var(k).ok()),
        }),
        account: env("ACCOUNT_ID")?,
        operators: operators_setting(&env("OPERATOR_PRINCIPALS")?).map_err(Error::from)?,
        repo_names: RepoNames::from_lookup(|k| std::env::var(k).ok()).map_err(Error::from)?,
        default_model: control_api::direct_models::stage_default_from_lookup(|k| {
            std::env::var(k).ok()
        })
        .map_err(Error::from)?,
        default_engine: control_api::direct_models::stage_default_engine_from_lookup(|k| {
            std::env::var(k).ok()
        })
        .map_err(Error::from)?,
        opencode_default_model: control_api::direct_models::stage_opencode_default_from_lookup(
            |k| std::env::var(k).ok(),
        )
        .map_err(Error::from)?,
        // Issue 1319: the stage's setting HAMH_DELIVERY_WORKFLOW_FILES; a word other than on or off stops the start.
        workflow_files: control_api::direct::workflow_files_from_lookup(|k| std::env::var(k).ok())
            .map_err(Error::from)?,
    };
    let deps = &deps;
    let release = ReleaseLabel::new(SsmReleaseLabel {
        client: aws_sdk_ssm::Client::new(&config),
        prefix: env("DEPLOYMENT_PARAMETER_PREFIX")?,
    });
    let release = &release;
    lambda_http::run(service_fn(move |req: Request| async move {
        serve(&req, deps, release).await.map_err(Error::from)
    }))
    .await
}
