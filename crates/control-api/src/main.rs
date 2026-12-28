//! Lambda entry point for the public `/v1` API (API Gateway REST, AWS_IAM auth).
//! Environment: `TABLE_NAME`, `BUCKET_NAME`, `RUN_STATE_MACHINE_ARN`, `ACCOUNT_ID`, `DEPLOYMENT_PARAMETER_PREFIX`
//! (`/hamh/<stage>`) and `OPERATOR_PRINCIPALS` (comma-separated ARN patterns allowed on `/v1/admin/*`). `CONTROLLER_PRINCIPALS` (optional, issue 1396)
//! names the stage's controller roles, comma separated: role ARNs of `ACCOUNT_ID` that may use every run route on any run of the stage; unset or
//! empty names none, and any other value stops the start. `HAMH_STAGE_DEPLOYED` (optional, issue 1329) holds the
//! deploy-only values of the stage; the deploy writes it after the stacks (`stage_values::StageDeployed`). `HAMH_REPO_NAMES` (optional, comma-separated) is the stage's rule for the
//! CodeCommit repository names an operator may allow; without it the rule is the default `hamh-e2e-*`. `HAMH_DEFAULT_MODEL` (optional) is the stage's
//! own default model (a selectable `id`; a wrong value stops the start). `HAMH_DEFAULT_ENGINE` (optional) is the stage's own default engine (an
//! engine id; a wrong value stops the start). `HAMH_OPENCODE_DEFAULT_MODEL` (optional) is the stage's own default model for the second engine
//! (`ham_core::engines::OPENCODE_WIRE`; the `id` of a selectable row of it; a wrong value stops the start). `RUN_SESSION_FUNCTION` (optional) names the function that prompt help
//! invokes; without it the route `POST /v1/prompt-help` answers `off`. `REPO_GATEWAY_FUNCTION` (optional, issue 1336) names the repo-gateway that
//! the start check reads a base branch through; without it the check reads no base. `DOWNLOAD_SIGNER_ROLE_ARN` (optional, issue 54) names the role
//! the download links of a run's deliverables and evidence are signed with (`signer`); without it they are signed with the function's own
//! credentials and the answer names no credential expiry. `TEST_ACCOUNT_AUTHORITY` is the stage's
//! test-account authority: `builders` lets an operator's start ask for it with `testAccount: true`; absent gives runs none; another word
//! stops the start.
//! The function is also the on-failure destination of the repo-gateway's asynchronous invoke
//! (issue 1393): a record that is no API Gateway event is the gateway's (`stage_failed`): for a stage still pending it writes the failure text where no object is and marks the stage failed.
//! The version every answer reports is the release label of the stage when it holds one for the source tree it runs, else the
//! version compiled in; `lambda::serve` is the whole path of a request, and this file only builds what it needs. The execution client is the
//! Step Functions/SSM adapter behind `stage_values::StageValues` and `stage_reads::StageReads` (issue 1329), built with the header's label
//! store by `stage_start::start_reads`: on a stage whose deploy wrote `HAMH_STAGE_DEPLOYED` the start's deploy-only values come from that
//! variable and its deploy lock from the harness table item, with no Parameter Store call; without it the start's Parameter Store reads are
//! tried again and kept briefly, as before. The header's release label follows the same rule (`stage_values::StageLabel`).

use aws_error_text::client;
use control_api::aws::{DynamoStore, S3Blobs};
use control_api::handler::Deps;
use control_api::lambda::{controllers_setting, operators_setting, serve};
use control_api::repo_names::RepoNames;
use control_api::stage_start::start_reads;
use control_api::version::ReleaseLabel;
use lambda_http::{Error, Request, service_fn};

fn env(name: &str) -> Result<String, Error> {
    std::env::var(name).map_err(|_| Error::from(format!("missing environment variable {name}")))
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    let config = aws_config::from_env()
        .retry_config(aws_error_text::retry())
        .load()
        .await;
    // Issue 1329, part c: the stage's reads and the header's label store, built once for the life of this container (`stage_start`).
    let reads = start_reads(
        &config,
        |k| std::env::var(k).ok(),
        |line| println!("{line}"),
    )
    .map_err(Error::from)?;
    // Issue 54: the role the download links of the deliverables and the evidence are signed with, when the stage names it.
    let signer = match control_api::signer::signer_role_from_lookup(|k| std::env::var(k).ok()) {
        Some(arn) => Some(
            control_api::signer::from_config(&config, &arn, control_api::handler::DOWNLOAD_URL_TTL)
                .await,
        ),
        None => None,
    };
    let account = env("ACCOUNT_ID")?;
    let deps = Deps {
        store: DynamoStore {
            client: client!(aws_sdk_dynamodb, &config),
            table: env("TABLE_NAME")?,
        },
        blobs: S3Blobs {
            client: client!(aws_sdk_s3, &config),
            bucket: env("BUCKET_NAME")?,
            credentials: config.credentials_provider(),
            signer,
        },
        execution: reads.execution,
        account: account.clone(),
        operators: operators_setting(&env("OPERATOR_PRINCIPALS")?).map_err(Error::from)?,
        // Issue 1396: the stage's controller roles; unset is none, and a value that is no role ARN of the stage's account stops the start.
        controllers: controllers_setting(
            &std::env::var("CONTROLLER_PRINCIPALS").unwrap_or_default(),
            &account,
        )
        .map_err(Error::from)?,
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
        // Issue 773: the stage's test-account authority TEST_ACCOUNT_AUTHORITY; a word other than builders stops the start.
        test_authority: control_api::test_account::authority_from_lookup(|k| std::env::var(k).ok())
            .map_err(Error::from)?,
    };
    let deps = &deps;
    let release = ReleaseLabel::new(reads.label);
    let release = &release;
    lambda_http::run(service_fn(move |req: Request| async move {
        // Protocol 1.90.0 (issue 1393): the on-failure record of the repo-gateway's asynchronous invoke is no API request.
        if let Some(done) = control_api::stage_failed::serve(&req, deps).await {
            return done;
        }
        serve(&req, deps, release).await.map_err(Error::from)
    }))
    .await
}
