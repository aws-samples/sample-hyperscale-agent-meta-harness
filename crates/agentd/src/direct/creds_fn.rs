//! The session credentials as a function that the route probe and the driver use to sign Bedrock
//! calls.
use harness_protocol::api::internal::ProcessCredentials;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

pub type CredsFuture = Pin<Box<dyn Future<Output = Result<ProcessCredentials, String>> + Send>>;
/// The session credentials, fresh for each upstream call.
pub type CredsFn = Arc<dyn Fn() -> CredsFuture + Send + Sync>;
