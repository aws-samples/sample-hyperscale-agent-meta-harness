//! Protocol 1.90.0 (issue 54): when the signer role gives no credentials (IAM propagation just after the first deploy made the
//! role, an STS throttle or outage), a download link of a deliverable or the evidence is signed with the function's own credentials, as
//! before the role existed. The function's role still holds `PresignArtifacts`, so `ham pull` and `ham link` keep working; the answer leaves
//! `credentialExpiresAt` out, since those credentials name no expiry the link can trust, and the failure is one log line. The providers are
//! stand-ins: no test reaches AWS.
#![allow(clippy::unwrap_used)]

use aws_credential_types::provider::error::CredentialsError;
use aws_credential_types::provider::{ProvideCredentials, future};
use aws_sdk_s3::config::{Credentials, SharedCredentialsProvider};
use control_api::aws::S3Blobs;
use control_api::handler::Blobs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

const LIFETIME: Duration = Duration::from_secs(900);
const KEY: &str = "runs/01K6A0000000000000000000S7/evidence/direct.json";

/// A signer whose role gives no credentials; counts the calls.
#[derive(Debug)]
struct NoCredentials(Arc<AtomicUsize>);

impl ProvideCredentials for NoCredentials {
    fn provide_credentials<'a>(&'a self) -> future::ProvideCredentials<'a>
    where
        Self: 'a,
    {
        self.0.fetch_add(1, Ordering::SeqCst);
        future::ProvideCredentials::ready(Err(CredentialsError::provider_error(
            "AssumeRole: AccessDenied (the role is not assumable yet)",
        )))
    }
}

/// The function's own credentials: they expire in an hour, as session credentials of a Lambda role do.
fn blobs(signer: SharedCredentialsProvider) -> S3Blobs {
    let own = Credentials::new(
        "AKIDLAMBDAOWN",
        "test-secret-not-a-key",
        Some("test-session-token".into()),
        Some(SystemTime::now() + Duration::from_secs(3_600)),
        "env",
    );
    S3Blobs {
        client: aws_sdk_s3::Client::from_conf(
            aws_sdk_s3::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_s3::config::Region::new("us-west-2"))
                .credentials_provider(own.clone())
                .build(),
        ),
        bucket: "hamh-direct-harness-000000000000".into(),
        credentials: Some(SharedCredentialsProvider::new(own)),
        signer: Some(signer),
    }
}

fn credential_of(url: &str) -> String {
    url.split_once('?')
        .unwrap()
        .1
        .split('&')
        .find_map(|kv| kv.strip_prefix("X-Amz-Credential="))
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn int_p190_566fix_a_signer_without_credentials_signs_with_the_functions_own_and_names_no_expiry()
 {
    let calls = Arc::new(AtomicUsize::new(0));
    let out = blobs(SharedCredentialsProvider::new(NoCredentials(calls.clone())))
        .presign_get_version(KEY, Some("v7"), LIFETIME)
        .await
        .expect("the link is signed with the function's own credentials, not answered 503");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the role was asked once");
    assert!(
        credential_of(&out.url).starts_with("AKIDLAMBDAOWN"),
        "{}",
        out.url
    );
    assert!(out.url.contains("versionId=v7"), "{}", out.url);
    assert_eq!(out.credential_expires_at, None, "{out:?}");
    let json = serde_json::to_value(&out).unwrap();
    assert!(json.get("credentialExpiresAt").is_none(), "{json}");
    assert!(!out.expires_at.is_empty());
}

/// The signer `main.rs` builds (`signer::from_config`, an `AssumeRoleProvider` of the role inside a `DownloadSigner`), against a recorded STS
/// that refuses the role (AccessDenied, as just after the first deploy made it): the link is still signed, with the function's own
/// credentials, and names no credential expiry. A key outside a run's deliverables and evidence is never asked of the role.
#[tokio::test]
async fn int_p190_566fix_the_signer_main_builds_falls_back_when_sts_refuses_the_role() {
    use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
    use aws_smithy_types::body::SdkBody;
    let denied = r#"<ErrorResponse><Error><Type>Sender</Type><Code>AccessDenied</Code><Message>not authorized to assume the role</Message></Error></ErrorResponse>"#;
    let sts = StaticReplayClient::new(vec![ReplayEvent::new(
        http::Request::builder()
            .uri("https://sts.us-west-2.amazonaws.com/")
            .body(SdkBody::empty())
            .unwrap(),
        http::Response::builder()
            .status(403)
            .body(SdkBody::from(denied))
            .unwrap(),
    )]);
    let config = aws_config::defaults(aws_config::BehaviorVersion::latest())
        .region(aws_config::Region::new("us-west-2"))
        .credentials_provider(Credentials::new(
            "AKIDLAMBDAOWN",
            "test-secret-not-a-key",
            None,
            None,
            "env",
        ))
        .retry_config(aws_config::retry::RetryConfig::disabled())
        .http_client(sts.clone())
        .load()
        .await;
    let signer = control_api::signer::from_config(
        &config,
        "arn:aws:iam::000000000000:role/hamh-direct-download-signer",
        LIFETIME,
    )
    .await;
    let out = blobs(signer)
        .presign_get(KEY, LIFETIME)
        .await
        .expect("signed with the function's own credentials");
    assert!(
        credential_of(&out.url).starts_with("AKIDLAMBDAOWN"),
        "{}",
        out.url
    );
    assert_eq!(out.credential_expires_at, None);
    assert!(sts.actual_requests().count() >= 1, "the role was asked");
    // A key under runs/ with no run is outside the role's grant.
    assert!(!control_api::signer::signer_covers("runs/"));
    assert!(!control_api::signer::signer_covers("runs/only-a-run"));
}
