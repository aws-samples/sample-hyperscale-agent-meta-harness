//! Issue 54: a download link of a deliverable or the evidence is signed with the credentials of the role `DownloadSigner`, which
//! control-api assumes for 3,600 seconds and keeps in the process (`signer::DownloadSigner`). The Lambda environment's own credentials
//! report no expiry, so a link signed with them could not say when it stops working; an assumed role's credentials have one. The answer's
//! `expiresAt` is the sooner of the link's lifetime and the credentials' expiry, and `credentialExpiresAt` is the expiry; credentials
//! without one leave the member out. The signer assumes again when fewer than the link's lifetime plus 60 seconds remain. A key the
//! role's grant does not cover (a saved copy, the bundle a run started from) is signed with the Lambda's own credentials, as before.
//! The providers here are fakes: no test reaches AWS.
#![allow(clippy::unwrap_used)]

use aws_credential_types::provider::{ProvideCredentials, future};
use aws_sdk_s3::config::{Credentials, SharedCredentialsProvider};
use control_api::aws::S3Blobs;
use control_api::handler::Blobs;
use control_api::signer::{
    DownloadSigner, REFRESH_MARGIN, SIGNER_ROLE_VAR, SIGNER_SESSION_S, signer_covers,
    signer_role_from_lookup,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const LIFETIME: Duration = Duration::from_secs(900);
const KEY: &str =
    "runs/01K6A0000000000000000000S7/deliverable/calc-01K6A0000000000000000000S7-abc1234.zip";

fn now_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Gives credentials of the access key `key` that expire `life` from each call, or never; counts the calls.
#[derive(Debug)]
struct Fake {
    key: &'static str,
    life: Option<Duration>,
    calls: Arc<AtomicUsize>,
}

impl ProvideCredentials for Fake {
    fn provide_credentials<'a>(&'a self) -> future::ProvideCredentials<'a>
    where
        Self: 'a,
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let expiry = self.life.map(|l| SystemTime::now() + l);
        future::ProvideCredentials::ready(Ok(Credentials::new(
            self.key,
            "test-secret-not-a-key",
            Some("test-session-token".into()),
            expiry,
            "fake",
        )))
    }
}

fn fake(
    key: &'static str,
    life: Option<Duration>,
) -> (SharedCredentialsProvider, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let p = SharedCredentialsProvider::new(Fake {
        key,
        life,
        calls: calls.clone(),
    });
    (p, calls)
}

fn blobs(signer: Option<SharedCredentialsProvider>) -> S3Blobs {
    let own = Credentials::new("AKIDLAMBDAOWN", "test-secret-not-a-key", None, None, "env");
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
        signer,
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

#[test]
fn i54_the_role_comes_from_its_variable_and_unset_means_none() {
    assert_eq!(SIGNER_ROLE_VAR, "DOWNLOAD_SIGNER_ROLE_ARN");
    let arn = "arn:aws:iam::000000000000:role/hamh-direct-download-signer";
    assert_eq!(
        signer_role_from_lookup(|k| (k == SIGNER_ROLE_VAR).then(|| arn.to_string())),
        Some(arn.to_string())
    );
    assert_eq!(signer_role_from_lookup(|_| None), None);
    assert_eq!(signer_role_from_lookup(|_| Some("  ".into())), None);
    assert_eq!(SIGNER_SESSION_S, 3_600);
    assert_eq!(REFRESH_MARGIN, Duration::from_secs(60));
}

#[test]
fn i54_the_role_covers_the_deliverables_and_the_evidence_of_a_run_only() {
    assert!(signer_covers(KEY));
    assert!(signer_covers(
        "runs/01K6A0000000000000000000S7/evidence/EVIDENCE.md"
    ));
    for other in [
        "runs/01K6A0000000000000000000S7/agents/direct/turns/1/snapshot.bundle",
        "runs/01K6A0000000000000000000S7/input/repo.bundle",
        "runs/01K6A0000000000000000000S7/hidden/deliverable/x.zip",
        "deliverable/x.zip",
    ] {
        assert!(!signer_covers(other), "{other}");
    }
}

/// Whether `at` is the RFC 3339 form of a second from `lo` to `hi`.
fn within(lo: u64, hi: u64, at: &str) -> bool {
    (lo..=hi).any(|s| control_api::ids::rfc3339(s) == at)
}

#[tokio::test]
async fn i54_credentials_that_outlast_the_link_give_the_link_its_lifetime_and_name_their_expiry() {
    let (inner, _) = fake("AKIDSIGNERROLE", Some(Duration::from_secs(3_600)));
    let signer = DownloadSigner::new(inner, LIFETIME);
    let before = now_s();
    let out = blobs(Some(SharedCredentialsProvider::new(signer)))
        .presign_get(KEY, LIFETIME)
        .await
        .unwrap();
    let after = now_s();
    assert!(
        credential_of(&out.url).starts_with("AKIDSIGNERROLE"),
        "{}",
        out.url
    );
    assert!(
        within(before + 900, after + 900, &out.expires_at),
        "{}",
        out.expires_at
    );
    let lapse = out
        .credential_expires_at
        .clone()
        .expect("TRIGGER: the answer names the expiry of the signing credentials");
    assert!(within(before + 3_599, after + 3_600, &lapse), "{lapse}");
}

#[tokio::test]
async fn i54_credentials_that_lapse_first_cut_the_link_to_their_expiry() {
    // The signer hands out what it has: its inner provider only gives credentials of 300 s.
    let (inner, _) = fake("AKIDSIGNERROLE", Some(Duration::from_secs(300)));
    let signer = DownloadSigner::new(inner, LIFETIME);
    let before = now_s();
    let out = blobs(Some(SharedCredentialsProvider::new(signer)))
        .presign_get(KEY, LIFETIME)
        .await
        .unwrap();
    let lapse = out
        .credential_expires_at
        .clone()
        .expect("TRIGGER: the answer names the expiry of the signing credentials");
    assert_eq!(out.expires_at, lapse, "the link ends with its credentials");
    assert!(within(before + 299, now_s() + 300, &lapse), "{lapse}");
}

#[tokio::test]
async fn i54_credentials_without_an_expiry_leave_the_member_out() {
    let (inner, _) = fake("AKIDNOEXPIRY", None);
    let out = blobs(Some(inner)).presign_get(KEY, LIFETIME).await.unwrap();
    assert!(
        credential_of(&out.url).starts_with("AKIDNOEXPIRY"),
        "{}",
        out.url
    );
    assert_eq!(out.credential_expires_at, None);
    // Without a signer the Lambda's own credentials sign, and they report none either.
    let out = blobs(None).presign_get(KEY, LIFETIME).await.unwrap();
    assert!(
        credential_of(&out.url).starts_with("AKIDLAMBDAOWN"),
        "{}",
        out.url
    );
    assert_eq!(out.credential_expires_at, None);
    let json = serde_json::to_value(&out).unwrap();
    assert!(json.get("credentialExpiresAt").is_none(), "{json}");
}

#[tokio::test]
async fn i54_a_key_outside_the_grant_is_signed_with_the_lambdas_own_credentials() {
    let (inner, calls) = fake("AKIDSIGNERROLE", Some(Duration::from_secs(3_600)));
    let out = blobs(Some(inner))
        .presign_get_version(
            "runs/01K6A0000000000000000000S7/agents/direct/turns/1/snapshot.bundle",
            Some("v1"),
            LIFETIME,
        )
        .await
        .unwrap();
    assert!(
        credential_of(&out.url).starts_with("AKIDLAMBDAOWN"),
        "{}",
        out.url
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0, "the role is not asked");
}

#[tokio::test]
async fn i54_the_signer_keeps_its_credentials_and_assumes_again_when_too_little_is_left() {
    // An hour: kept for the next link.
    let (inner, calls) = fake("AKIDSIGNERROLE", Some(Duration::from_secs(3_600)));
    let signer = DownloadSigner::new(inner, LIFETIME);
    let a = signer.provide_credentials().await.unwrap();
    let b = signer.provide_credentials().await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(a.expiry(), b.expiry());
    // 950 s, fewer than the lifetime plus 60 s: each link assumes again.
    let (inner, calls) = fake("AKIDSIGNERROLE", Some(Duration::from_secs(950)));
    let signer = DownloadSigner::new(inner, LIFETIME);
    signer.provide_credentials().await.unwrap();
    signer.provide_credentials().await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    // No expiry: kept.
    let (inner, calls) = fake("AKIDNOEXPIRY", None);
    let signer = DownloadSigner::new(inner, LIFETIME);
    signer.provide_credentials().await.unwrap();
    signer.provide_credentials().await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
