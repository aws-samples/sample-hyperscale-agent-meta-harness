//! Issue 54 (protocol 1.90.0): the signer of the download links of a run's deliverables and evidence. The Lambda environment's own
//! credentials report no expiry, so a link signed with them cannot say when it stops working. control-api assumes the role
//! `DownloadSigner` (its ARN is `DOWNLOAD_SIGNER_ROLE_ARN`; the control stack makes it, trusted by the control-api role alone and granted
//! `s3:GetObject` on `runs/*/deliverable/*` and `runs/*/evidence/*`) for [`SIGNER_SESSION_S`] seconds, the most role chaining allows, and
//! keeps the credentials in the process. [`DownloadSigner`] gives the kept credentials while more than the link's lifetime plus
//! [`REFRESH_MARGIN`] remain and assumes again otherwise, so a link it signs lives its whole lifetime unless the role's own session is
//! shorter. `aws::S3Blobs` signs a key [`signer_covers`] with it and every other key with the Lambda's own credentials, as before. Unset,
//! nothing is assumed and every link is signed as before.

use aws_sdk_s3::config::{Credentials, ProvideCredentials, SharedCredentialsProvider};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// The variable that names the role's ARN.
pub const SIGNER_ROLE_VAR: &str = "DOWNLOAD_SIGNER_ROLE_ARN";
/// The session the role is assumed for: an hour, the most a role assumed by a role's session may hold.
pub const SIGNER_SESSION_S: u64 = 3_600;
/// What must be left of the kept credentials beyond the link's lifetime for them to sign another link.
pub const REFRESH_MARGIN: Duration = Duration::from_secs(60);

/// The role's ARN from the function's environment; unset or blank means no signer role.
pub fn signer_role_from_lookup(get: impl Fn(&str) -> Option<String>) -> Option<String> {
    get(SIGNER_ROLE_VAR)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Whether the role's grant covers `key`: an object under a run's `deliverable/` or `evidence/` prefix, the resources of the role's one
/// read grant (`runs/*/deliverable/*`, `runs/*/evidence/*`). A key it does not cover is signed with the Lambda's own credentials.
pub fn signer_covers(key: &str) -> bool {
    let Some(rest) = key.strip_prefix("runs/") else {
        return false;
    };
    let Some((run, path)) = rest.split_once('/') else {
        return false;
    };
    !run.is_empty()
        && ["deliverable/", "evidence/"]
            .iter()
            .any(|p| path.strip_prefix(p).is_some_and(|f| !f.is_empty()))
}

/// The credentials provider of the download links: the credentials of `inner` (the assumed role), kept while they can sign a link of
/// `lifetime` and fetched again once fewer than `lifetime` plus [`REFRESH_MARGIN`] remain. Credentials without an expiry are kept.
#[derive(Debug)]
pub struct DownloadSigner {
    inner: SharedCredentialsProvider,
    lifetime: Duration,
    kept: Mutex<Option<Credentials>>,
}

impl DownloadSigner {
    pub fn new(inner: SharedCredentialsProvider, lifetime: Duration) -> Self {
        Self {
            inner,
            lifetime,
            kept: Mutex::new(None),
        }
    }

    /// The kept credentials while they last long enough, at `now`.
    fn usable(&self, now: SystemTime) -> Option<Credentials> {
        let kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        kept.as_ref()
            .filter(|c| {
                c.expiry()
                    .is_none_or(|e| e > now + self.lifetime + REFRESH_MARGIN)
            })
            .cloned()
    }

    async fn credentials(&self) -> aws_credential_types::provider::Result {
        if let Some(c) = self.usable(SystemTime::now()) {
            return Ok(c);
        }
        let fresh = self.inner.provide_credentials().await?;
        *self.kept.lock().unwrap_or_else(|p| p.into_inner()) = Some(fresh.clone());
        Ok(fresh)
    }
}

impl ProvideCredentials for DownloadSigner {
    fn provide_credentials<'a>(
        &'a self,
    ) -> aws_credential_types::provider::future::ProvideCredentials<'a>
    where
        Self: 'a,
    {
        aws_credential_types::provider::future::ProvideCredentials::new(self.credentials())
    }
}

/// The signer of a stage whose function names the role: the role assumed with the Lambda's configuration for [`SIGNER_SESSION_S`],
/// wrapped in a [`DownloadSigner`] for links of `lifetime`. Nothing is called until the first link is signed.
pub async fn from_config(
    config: &aws_config::SdkConfig,
    role_arn: &str,
    lifetime: Duration,
) -> SharedCredentialsProvider {
    let assumed = aws_config::sts::AssumeRoleProvider::builder(role_arn)
        .configure(config)
        .session_name("control-api-download-signer")
        .session_length(Duration::from_secs(SIGNER_SESSION_S))
        .build()
        .await;
    SharedCredentialsProvider::new(DownloadSigner::new(
        SharedCredentialsProvider::new(assumed),
        lifetime,
    ))
}
