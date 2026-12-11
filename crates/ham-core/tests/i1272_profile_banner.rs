//! Issue 1272: the banner of a backend whose profile cannot be used is no "sign in needed". A profile the AWS files do not define, a profile
//! without credentials and a missing Region cannot be fixed by signing in: the banner names the cause and the two settings to check. A login that has lapsed keeps "sign in needed" and its command.
#![allow(clippy::unwrap_used)]

use ham_core::backends::{BackendInfo, BackendView, Health};

fn view(alias: &str, health: Health) -> BackendView {
    BackendView {
        backends: vec![BackendInfo {
            alias: alias.into(),
            health,
            version: None,
            stale: false,
            customer_content: false,
            profile: Some("nowhere".into()),
        }],
    }
}

fn signed_out(fix: &str) -> Health {
    Health::SignedOut { fix: fix.into() }
}

#[test]
fn i1272_an_undefined_profile_is_no_sign_in_needed_and_names_what_to_check() {
    let cause = "the credential provider was not enabled: profile `nowhere` was not defined: could not find source profile nowhere referenced from the root profile";
    let banners = view("spare", signed_out(cause)).banners();
    assert_eq!(
        banners,
        [format!(
            "spare: profile not usable: {cause}; check awsProfile and region of this backend in config.toml"
        )]
    );
    assert!(!banners[0].contains("sign in"), "{banners:?}");
}

#[test]
fn i1272_a_missing_region_is_no_sign_in_needed() {
    // A plane that could not be built carries the transport's whole text.
    let cause = "AWS credentials: no Region: set region in config.toml, AWS_REGION, or the profile's region";
    let banners = view("spare", signed_out(cause)).banners();
    assert_eq!(
        banners,
        [format!(
            "spare: profile not usable: {cause}; check awsProfile and region of this backend in config.toml"
        )]
    );
}

/// Guard, green on the base too: a lapsed login still reads "sign in needed" with the command that signs in again.
#[test]
fn i1272_a_lapsed_login_still_reads_sign_in_needed() {
    let banners = view(
        "spare",
        signed_out("the sign-in has lapsed; run: aws sso login --profile nowhere"),
    )
    .banners();
    assert_eq!(
        banners,
        ["spare: sign in needed: the sign-in has lapsed; run: aws sso login --profile nowhere"]
    );
}

/// The words of a profile that cannot be used are the SDK's own for its error kinds `CredentialsNotLoaded` and `InvalidConfiguration` (a test
/// of the `ham` crate holds them to the SDK) and the signer's own for a missing Region; any other credentials failure (a lapsed or missing
/// login, a credential process that fails) is a sign-in matter. Read through the banner, the one place the words are shown.
#[test]
fn i1272_the_cause_of_a_credentials_failure_decides_its_words() {
    let banner = |fix: &str| view("spare", signed_out(fix)).banners().join("\n");
    for unusable in [
        "the credential provider was not enabled: profile `nowhere` was not defined: could not find source profile nowhere referenced from the root profile",
        "AWS credentials: the credential provider was not enabled",
        "no Region: set region in config.toml, AWS_REGION, or the profile's region",
        "the credentials provider was not properly configured: ProfileFile provider could not be built: profile `x` did not contain credential information",
    ] {
        let b = banner(unusable);
        assert!(b.starts_with("spare: profile not usable: "), "{b}");
    }
    for lapsed in [
        "the credentials expired at 2026-12-09T17:00:00Z. Run: aws sso login --profile work",
        "an error occurred while loading credentials: Error when retrieving token from sso: Token has expired and refresh failed",
        "the sign-in has lapsed; sign in again",
    ] {
        assert_eq!(banner(lapsed), format!("spare: sign in needed: {lapsed}"));
    }
}
