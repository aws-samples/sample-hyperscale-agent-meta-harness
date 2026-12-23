//! Issue 1272: `ham doctor` and `ham runs` with a backend that cannot sign in and one that cannot be reached, against loopback stand-ins. Every
//! line of a backend that cannot sign in names the cause its identity line names, never the SDK's "already taken" and never "the backend reports
//! no version"; a backend whose endpoint refuses the connection is reported as not reachable with its endpoint, blames no profile, and the
//! doctor ends well inside its deadline. An undefined profile is no "sign in needed" in `ham runs`; an expired sign-in still is.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::stages;

use stages::doctor::{Spec, closed_port, config, dropping, ham, home, lines_of, row, serve};

/// The profile a backend of these tests names that the AWS files of `stages::doctor::home` do not define (they define only `other`).
const UNDEFINED: &str = "nowhere";

/// The detail of the line `name` of `alias`, after `<alias>: ` (with `None`, the detail of a one-backend line).
fn detail<'a>(out: &'a str, name: &str, alias: Option<&str>) -> &'a str {
    out.lines()
        .find_map(|l| {
            let mut w = l.splitn(3, ' ');
            let (_, n, d) = (w.next()?, w.next()?, w.next()?);
            if n != name {
                return None;
            }
            match alias {
                Some(a) => d.strip_prefix(&format!("{a}: ")),
                None => Some(d),
            }
        })
        .unwrap_or_else(|| panic!("no {name} line of {alias:?}:\n{out}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1272_every_doctor_line_of_a_backend_that_cannot_sign_in_names_its_identity_cause() {
    let work = serve(Spec::healthy("111111111111", &["cc:hamh-e2e-work-a"])).await;
    let spare = serve(Spec::healthy("222222222222", &["cc:hamh-e2e-spare-a"])).await;
    let h = home(
        "signin",
        &config(&[("default", &work, None), ("spare", &spare, Some(UNDEFINED))]),
    );
    let d = ham(&h, &["doctor"]).await;
    println!("{}{}", d.out, d.err);
    assert_eq!(d.code, 1, "{}{}", d.out, d.err);
    let identity = detail(&d.out, "identity", Some("spare"));
    let cause = identity
        .strip_prefix(&format!("profile {UNDEFINED}: "))
        .unwrap_or_else(|| panic!("the identity line names the profile: {identity}"));
    assert!(cause.contains("`nowhere` was not defined"), "{cause}");
    let lines = lines_of(&d.out, "spare");
    for l in &lines {
        assert!(!l.contains("already taken"), "{l}");
        assert!(!l.contains("reports no version"), "{l}");
        if !l.contains(" git-host ") {
            assert!(
                l.contains(cause),
                "every line names the identity line's cause: {l}"
            );
        }
    }
    // The provider-data-sharing line is made for the backend that cannot sign as well, with the same cause; no read is tried for it.
    for name in [
        "api",
        "versions",
        "catalog",
        "allowlist",
        "model-quotas",
        "provider-data-sharing",
    ] {
        assert!(
            lines.iter().any(|l| l.split(' ').nth(1) == Some(name)),
            "{name}: {lines:#?}"
        );
    }
    // The backend that signs keeps its own lines and its entries.
    assert!(
        detail(&d.out, "identity", Some("default")).contains("account 111111111111"),
        "{}",
        d.out
    );
    assert!(
        d.out.contains("PASS allowlist default: 1 entries"),
        "{}",
        d.out
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1272_a_backend_at_a_closed_port_is_not_reachable_blames_no_profile_and_doctor_ends_soon()
{
    let work = serve(Spec::healthy("111111111111", &["cc:hamh-e2e-work-a"])).await;
    let down = closed_port().await;
    let h = home(
        "closed",
        &config(&[("default", &work, None), ("lab", &down, None)]),
    );
    let d = ham(&h, &["doctor"]).await;
    println!("{}{}\ndoctor took {:?}", d.out, d.err, d.took);
    assert_eq!(d.code, 1, "{}{}", d.out, d.err);
    // A refused connection is known at once: the doctor does not spend its 20 s deadline, nor the 7.5 s of waits of the five tries of the retry
    // policy, on it. The one attempt is counted by a stand-in that records every request
    // (`int_d_564fix_a_backend_that_drops_every_connection_is_asked_once_among_several`), not by the wall clock of a loaded host.
    let lines = lines_of(&d.out, "lab");
    for name in [
        "identity",
        "api",
        "versions",
        "catalog",
        "allowlist",
        "provider-data-sharing",
    ] {
        assert!(
            lines.iter().any(|l| l.split(' ').nth(1) == Some(name)),
            "{name}: {lines:#?}"
        );
    }
    for l in lines.iter().filter(|l| !l.contains(" git-host ")) {
        assert!(l.contains("not reachable"), "{l}");
        assert!(l.contains(&down), "the line names the endpoint: {l}");
        assert!(!l.contains("profile "), "no line blames a profile: {l}");
        assert!(!l.contains("no answer in 20 s"), "{l}");
        assert!(!l.contains("reports no version"), "{l}");
    }
    let identity = detail(&d.out, "identity", Some("lab"));
    assert!(identity.starts_with("not checked: "), "{identity}");
    assert!(
        d.out.contains("PASS identity default: ")
            && d.out.contains("PASS allowlist default: 1 entries"),
        "{}",
        d.out
    );
}

/// Issue 1271: a client with one backend whose endpoint refuses the connection. The identity call makes one attempt (no 7.5 s
/// of retries of a refused connection), and the versions line names why the version was not read, as with several backends, never "the backend
/// reports no version".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1272_a_one_backend_doctor_at_a_closed_port_tries_once_and_says_why_no_version_was_read() {
    let down = closed_port().await;
    let h = home("closed-one", &config(&[("default", &down, None)]));
    let d = ham(&h, &["doctor"]).await;
    println!("{}{}\ndoctor took {:?}", d.out, d.err, d.took);
    assert_eq!(d.code, 1, "{}{}", d.out, d.err);
    // The one attempt is counted by a stand-in that records every request (`int_d_564fix_a_one_backend_doctor_asks_a_backend_that_drops_every_connection_once`),
    // not by the wall clock of a loaded host.
    let versions = detail(&d.out, "versions", None);
    assert!(
        versions.contains("the version was not read"),
        "{versions}\n{}",
        d.out
    );
    assert!(!d.out.contains("reports no version"), "{}", d.out);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1272_a_signer_asked_again_gives_the_first_failure_and_not_already_taken() {
    // One backend whose profile is not defined: the doctor's calls ask the one signer again and again. The SDK's profile provider answers
    // every ask after the first with "initialization error already taken"; the signer gives the first failure's cause each time.
    let only = serve(Spec::healthy("111111111111", &["cc:hamh-e2e-one-a"])).await;
    let h = home("signer", &config(&[("default", &only, Some(UNDEFINED))]));
    let d = ham(&h, &["doctor"]).await;
    println!("{}{}", d.out, d.err);
    assert_eq!(d.code, 1, "{}{}", d.out, d.err);
    assert!(!d.out.contains("already taken"), "{}", d.out);
    for name in ["identity", "catalog", "allowlist"] {
        assert!(
            detail(&d.out, name, None).contains("`nowhere` was not defined"),
            "{name}: {}",
            d.out
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1272_ham_runs_says_profile_not_usable_and_no_sign_in_for_an_undefined_profile() {
    let work = serve(Spec {
        runs: vec![row("01K6A0000000000000000000W1", "2026-12-09T10:00:00Z")],
        ..Spec::healthy("111111111111", &[])
    })
    .await;
    let spare = serve(Spec::healthy("222222222222", &[])).await;
    let h = home(
        "runs",
        &config(&[("default", &work, None), ("spare", &spare, Some(UNDEFINED))]),
    );
    let r = ham(&h, &["runs"]).await;
    println!("{}{}", r.out, r.err);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    assert!(r.out.contains("01K6A0000000000000000000W1"), "{}", r.out);
    let banner = r
        .err
        .lines()
        .find(|l| l.starts_with("spare: "))
        .unwrap_or_else(|| panic!("no banner of spare:\n{}", r.err));
    assert!(!banner.to_lowercase().contains("sign in"), "{banner}");
    assert!(
        banner.starts_with("spare: profile not usable: "),
        "{banner}"
    );
    assert!(banner.contains("`nowhere` was not defined"), "{banner}");
    assert!(banner.contains("awsProfile"), "{banner}");
}

/// Guard, green on the base too: a backend whose gateway says the sign-in expired still reads "sign in needed", with the login command.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1272_an_expired_sign_in_still_reads_sign_in_needed() {
    let work = serve(Spec::healthy("111111111111", &[])).await;
    let lapsed = serve(Spec {
        expired: true,
        ..Spec::healthy("222222222222", &[])
    })
    .await;
    let h = home(
        "expired",
        &config(&[("default", &work, None), ("spare", &lapsed, None)]),
    );
    let r = ham(&h, &["runs"]).await;
    println!("{}{}", r.out, r.err);
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    assert!(
        r.err
            .lines()
            .any(|l| l == "spare: sign in needed: the sign-in has lapsed; sign in again"),
        "{}",
        r.err
    );
}

/// Guard, green on the base too: two healthy backends print every check line of each, led by its alias, all passing, in the order of the base
/// (the versions line of each backend last; the stand-ins read no quota, so no model-quotas line).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1272_a_healthy_two_backend_doctor_passes_every_line_of_each() {
    let work = serve(Spec::healthy("111111111111", &["cc:hamh-e2e-work-a"])).await;
    let spare = serve(Spec::healthy("222222222222", &[])).await;
    let h = home(
        "healthy",
        &config(&[("default", &work, None), ("spare", &spare, None)]),
    );
    let d = ham(&h, &["doctor"]).await;
    assert_eq!(d.code, 0, "{}{}", d.out, d.err);
    for alias in ["default", "spare"] {
        let names: Vec<&str> = lines_of(&d.out, alias)
            .iter()
            .filter_map(|l| l.split(' ').nth(1))
            .collect();
        assert_eq!(
            names,
            [
                "identity",
                "api",
                "catalog",
                "git-host",
                "allowlist",
                "versions",
                "default-model"
            ],
            "{alias}:\n{}",
            d.out
        );
    }
    assert!(!d.out.contains("FAIL "), "{}", d.out);
}

/// The words the banner reads for a profile that cannot be used are the SDK's own for its error kinds, written for the kind whatever the profile:
/// a change of the SDK's words fails here, not in front of a user. Read through the banner of a backend whose health holds the SDK's text.
#[test]
fn i1272_the_words_of_an_unusable_profile_are_the_sdks_own_for_its_error_kinds() {
    use aws_credential_types::provider::error::CredentialsError;
    use ham_core::backends::{BackendInfo, BackendView, Health};
    let banner = |fix: String| {
        BackendView {
            backends: vec![BackendInfo {
                alias: "spare".into(),
                health: Health::SignedOut { fix },
                version: None,
                stale: false,
                customer_content: false,
                profile: None,
            }],
        }
        .banners()
        .join("\n")
    };
    for kind in [
        CredentialsError::not_loaded("profile `x` was not defined"),
        CredentialsError::invalid_configuration("no credentials"),
    ] {
        let text = format!("AWS credentials: {kind}");
        let b = banner(text.clone());
        assert!(b.starts_with("spare: profile not usable: "), "{text}: {b}");
        assert!(!b.contains("sign in"), "{b}");
    }
    // A provider that failed while it loaded (a credential process that exits non-zero, an SSO token that expired) is a sign-in matter.
    let failed = format!(
        "AWS credentials: {}",
        CredentialsError::provider_error("token expired")
    );
    assert_eq!(
        banner(failed.clone()),
        format!("spare: sign in needed: {failed}")
    );
}

/// The routes `seen` asked, and how often each.
fn int_d_564fix_counts(
    seen: &std::sync::Mutex<Vec<String>>,
) -> std::collections::BTreeMap<String, usize> {
    let mut n = std::collections::BTreeMap::new();
    for r in seen.lock().unwrap().iter() {
        *n.entry(r.clone()).or_insert(0) += 1;
    }
    n
}

/// Issue 1271: a one-backend doctor whose backend drops every connection before it answers (a
/// failure of the transport the retry policy asks again, as a refused connection is) asks the identity call once, and each later call once:
/// the stand-in's record holds every attempt, so the count needs no clock.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn int_d_564fix_a_one_backend_doctor_asks_a_backend_that_drops_every_connection_once() {
    let (down, seen) = dropping().await;
    let h = home("dropping-one", &config(&[("default", &down, None)]));
    let d = ham(&h, &["doctor"]).await;
    println!("{}{}", d.out, d.err);
    assert_eq!(d.code, 1, "{}{}", d.out, d.err);
    let n = int_d_564fix_counts(&seen);
    assert_eq!(
        n.get("GET /direct/v1/whoami"),
        Some(&1),
        "one attempt of the identity call: {n:?}"
    );
    assert!(
        n.values().all(|c| *c == 1),
        "every call is asked once: {n:?}"
    );
    assert!(
        detail(&d.out, "versions", None).contains("the version was not read"),
        "{}",
        d.out
    );
}

/// The same with two backends: the one that drops every connection is asked the identity call once and nothing else, and the other keeps its
/// lines.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn int_d_564fix_a_backend_that_drops_every_connection_is_asked_once_among_several() {
    let work = serve(Spec::healthy("111111111111", &["cc:hamh-e2e-work-a"])).await;
    let (down, seen) = dropping().await;
    let h = home(
        "dropping-two",
        &config(&[("default", &work, None), ("lab", &down, None)]),
    );
    let d = ham(&h, &["doctor"]).await;
    println!("{}{}", d.out, d.err);
    assert_eq!(d.code, 1, "{}{}", d.out, d.err);
    let n = int_d_564fix_counts(&seen);
    assert_eq!(
        n.into_iter().collect::<Vec<_>>(),
        [("GET /direct/v1/whoami".to_string(), 1)],
        "one attempt of the identity call and no other call"
    );
    for l in lines_of(&d.out, "lab")
        .iter()
        .filter(|l| !l.contains(" git-host "))
    {
        assert!(l.contains("not reachable"), "{l}");
    }
    assert!(
        d.out.contains("PASS allowlist default: 1 entries"),
        "{}",
        d.out
    );
}
