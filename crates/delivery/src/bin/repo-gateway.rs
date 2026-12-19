//! `repo-gateway` Lambda (container image, arm64): the only holder of git write access.
//! Environment: `BUCKET_NAME`, `TABLE_NAME`, `HAMH_STAGE`, `HAMH_OWNER`, optional `GIT_BIN`,
//! `WORK_ROOT`, `HAMH_DELIVERY_THROTTLE_WAIT_S` (issue 1413). The Step Functions task input names the operation (`stage`, `new-repo`,
//! `push-pr`); the invocation's deadline bounds the tries of a throttled `push-pr` step. control-api invokes `fetch-branch` for a message
//! that brings in a branch (issue 1393), `stage-message-branch` asynchronously for the same stage off the request path, and the read-only
//! `base-exists` for its start check (issue 1336) and for the branch of a message.

use delivery::lambda::{Config, gateway, gateway_event_by, load_aws, serve_with_deadline};
use lambda_runtime::Error;

#[tokio::main]
async fn main() -> Result<(), Error> {
    let cfg = Config::from_env().map_err(Error::from)?;
    let handler = gateway(&cfg, &load_aws().await).map_err(|e| Error::from(e.to_string()))?;
    let handler = &handler;
    serve_with_deadline("repo-gateway", |input, deadline_ms| async move {
        gateway_event_by(handler, input, deadline_ms).await
    })
    .await
}
