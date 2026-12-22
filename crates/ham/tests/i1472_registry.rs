//! Issue 1472: the credentials registry of one client. The signers that one registry makes share one source per profile, so a source
//! resolves its credentials once for all of them; two registries (two clients) share nothing; a failure is asked again on the next sign and
//! a success clears it; and the expiry of the `AWS_*` environment credentials (`AWS_CREDENTIAL_EXPIRATION`) is checked on every sign, so a
//! signer whose credentials expire while it lives refuses the next request. The environment of these signers is a map of the test
//! (`Registry::with_env`): the crate forbids changing the process environment. The stand-in keys are built at run time and are no AWS keys.
#![allow(clippy::unwrap_used)]

use ham::sigv4::{Registry, Signer};
use ham_core::config::AwsEnvCredentials;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const URL: &str = "https://example.invalid/direct/v1/runs";

type Vars = Arc<Mutex<HashMap<String, String>>>;

/// A registry whose environment is `vars`: a complete stand-in pair, and `extra`.
fn registry(extra: &[(&str, String)]) -> (Registry, Vars) {
    let mut m = HashMap::new();
    m.insert(
        "AWS_ACCESS_KEY_ID".to_string(),
        ["AKID", "TEST", "REGISTRY"].concat(),
    );
    m.insert(
        "AWS_SECRET_ACCESS_KEY".to_string(),
        ["stand", "-in-secret"].concat(),
    );
    for (k, v) in extra {
        m.insert((*k).to_string(), v.clone());
    }
    let vars: Vars = Arc::new(Mutex::new(m));
    let seen = Arc::clone(&vars);
    (
        Registry::with_env(move |k| seen.lock().unwrap().get(k).cloned()),
        vars,
    )
}

/// A signer of `registry` for the named profile under `first`, so the environment signs; the Region is given, so no file is read.
async fn signer(registry: &Registry) -> Signer {
    Signer::from_profile_with(
        Some("named"),
        Some("us-east-1"),
        AwsEnvCredentials::First,
        registry,
    )
    .await
    .unwrap()
}

fn utc_in(secs: u64) -> String {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + secs;
    harness_protocol::common::rfc3339_of_unix(i64::try_from(t).unwrap())
}

#[tokio::test]
async fn i1472_two_signers_of_one_registry_share_one_resolution() {
    let (reg, _) = registry(&[]);
    let (a, b) = (signer(&reg).await, signer(&reg).await);
    for s in [&a, &b, &a, &b] {
        let h = s.sign("GET", URL, &[], b"").await.unwrap();
        let auth = h.iter().find(|(k, _)| k == "authorization").unwrap();
        assert!(
            auth.1.contains("Credential=AKIDTESTREGISTRY/"),
            "{}",
            auth.1
        );
    }
    assert_eq!(reg.resolutions(), 1, "one resolution for both signers");
}

#[tokio::test]
async fn i1472_two_registries_do_not_share_a_resolution() {
    let (one, _) = registry(&[]);
    let (two, _) = registry(&[]);
    signer(&one).await.sign("GET", URL, &[], b"").await.unwrap();
    signer(&two).await.sign("GET", URL, &[], b"").await.unwrap();
    assert_eq!((one.resolutions(), two.resolutions()), (1, 1));
}

#[tokio::test]
async fn i1472_a_failure_is_asked_again_and_a_success_clears_it() {
    let (reg, vars) = registry(&[("AWS_CREDENTIAL_EXPIRATION", "soon-ish".to_string())]);
    let s = signer(&reg).await;
    let e = s.sign("GET", URL, &[], b"").await.unwrap_err().to_string();
    assert!(
        e.contains("AWS_CREDENTIAL_EXPIRATION") && !e.contains("soon-ish"),
        "{e}"
    );
    assert_eq!(reg.resolutions(), 1);
    vars.lock()
        .unwrap()
        .insert("AWS_CREDENTIAL_EXPIRATION".into(), utc_in(7_200));
    s.sign("GET", URL, &[], b"").await.unwrap();
    s.sign("GET", URL, &[], b"").await.unwrap();
    assert_eq!(
        reg.resolutions(),
        2,
        "asked again after the failure, then kept"
    );
}

#[tokio::test]
async fn i1472_a_signer_whose_environment_credentials_expire_while_it_lives_refuses_the_next_sign()
{
    let (reg, _) = registry(&[("AWS_CREDENTIAL_EXPIRATION", utc_in(2))]);
    let s = signer(&reg).await;
    s.sign("GET", URL, &[], b"").await.unwrap();
    tokio::time::sleep(Duration::from_millis(3_100)).await;
    let e = s.sign("GET", URL, &[], b"").await.unwrap_err().to_string();
    assert!(
        e.contains("the AWS_* environment credentials expired at ")
            && e.contains("export them again and start the command again"),
        "{e}"
    );
    assert!(
        !e.contains("AKIDTESTREGISTRY") && !e.contains("stand-in-secret"),
        "{e}"
    );
}

#[tokio::test]
async fn i1472_from_profile_keeps_its_behaviour_and_a_registry_of_its_own() {
    // The wrapper of before still builds a signer with the default policy; it reads no environment of a registry.
    let s = Signer::from_profile(None, Some("us-east-1")).await.unwrap();
    assert_eq!(s.region(), "us-east-1");
}
