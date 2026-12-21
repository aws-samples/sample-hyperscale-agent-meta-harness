//! `bundle-validator` Lambda (container image, arm64; no secrets): branch, history, path,
//! protected-path, size and gitleaks checks on the verified bundle. Environment:
//! `BUCKET_NAME`, `TABLE_NAME`, `HAMH_STAGE`, `HAMH_OWNER`, optional `GIT_BIN`, `GITLEAKS_BIN`, `WORK_ROOT` and (issue 1340)
//! `HAMH_SECRET_REPAIR_HISTORY` (`keep`, the default, or `flatten`).

use delivery::lambda::{Config, load_aws, serve_by, validator, validator_event_by};
use lambda_runtime::Error;

#[tokio::main]
async fn main() -> Result<(), Error> {
    let cfg = Config::from_env().map_err(Error::from)?;
    let handler = validator(&cfg, &load_aws().await).map_err(|e| Error::from(e.to_string()))?;
    let handler = &handler;
    serve_by("bundle-validator", |input, deadline| async move {
        validator_event_by(handler, input, Some(deadline)).await
    })
    .await
}
