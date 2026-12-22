//! Issue 1470: `ham doctor` names the fix for a backend whose profile cannot be used, as the banner of `ham runs` does: with one backend or
//! several, the identity line of an undefined profile ends with "; check awsProfile and region of this backend in config.toml", and every
//! other line of that backend that carries the cause carries the sentence once. A sign-in that lapsed (a credential source that failed) and
//! an HTTP answer of the identity call get no such sentence.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::stages;

use stages::doctor::{Spec, config, ham, home, lines_of, serve};

const FIX: &str = "; check awsProfile and region of this backend in config.toml";
/// A profile the AWS files of `stages::doctor::home` do not define.
const UNDEFINED: &str = "nowhere";
/// A profile this file's AWS files define with a credential source that fails: a sign-in matter.
const FAILING: &str = "failing";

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

/// A home whose AWS files also define [`FAILING`], whose credential process exits non-zero.
fn home_with_failing(label: &str, config: &str) -> std::path::PathBuf {
    let h = home(label, config);
    std::fs::write(
        h.join("aws-config"),
        format!(
            "[profile other]\nregion = us-east-1\n\n[profile {FAILING}]\nregion = us-east-1\ncredential_process = /bin/false\n"
        ),
    )
    .unwrap();
    h
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1470_a_two_backend_doctor_names_the_fix_once_on_each_line_of_an_undefined_profile() {
    let work = serve(Spec::healthy("111111111111", &["cc:hamh-e2e-work-a"])).await;
    let spare = serve(Spec::healthy("222222222222", &["cc:hamh-e2e-spare-a"])).await;
    let h = home(
        "i1470-two",
        &config(&[("default", &work, None), ("spare", &spare, Some(UNDEFINED))]),
    );
    let d = ham(&h, &["doctor"]).await;
    println!("{}{}", d.out, d.err);
    assert_eq!(d.code, 1, "{}{}", d.out, d.err);
    let identity = detail(&d.out, "identity", Some("spare"));
    assert!(identity.ends_with(FIX), "{identity}");
    assert_eq!(identity.matches(FIX).count(), 1, "{identity}");
    let cause = identity
        .strip_prefix(&format!("profile {UNDEFINED}: "))
        .unwrap_or_else(|| panic!("the identity line names the profile: {identity}"));
    let lines = lines_of(&d.out, "spare");
    let mut carrying = 0;
    for l in &lines {
        if l.contains(" git-host ") {
            continue;
        }
        assert!(
            l.contains(cause),
            "every line names the identity line's cause: {l}"
        );
        assert_eq!(l.matches(FIX).count(), 1, "the fix once: {l}");
        carrying += 1;
    }
    assert!(carrying >= 6, "{lines:#?}");
    // The backend that signs carries no such sentence.
    assert!(
        lines_of(&d.out, "default").iter().all(|l| !l.contains(FIX)),
        "{}",
        d.out
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1470_a_one_backend_doctor_names_the_fix_on_its_identity_and_versions_lines() {
    let only = serve(Spec::healthy("111111111111", &["cc:hamh-e2e-one-a"])).await;
    let h = home("i1470-one", &config(&[("default", &only, Some(UNDEFINED))]));
    let d = ham(&h, &["doctor"]).await;
    println!("{}{}", d.out, d.err);
    assert_eq!(d.code, 1, "{}{}", d.out, d.err);
    let identity = detail(&d.out, "identity", None);
    assert!(
        identity.starts_with(&format!("profile {UNDEFINED}: ")),
        "{identity}"
    );
    assert!(identity.contains("`nowhere` was not defined"), "{identity}");
    assert!(identity.ends_with(FIX), "{identity}");
    assert_eq!(identity.matches(FIX).count(), 1, "{identity}");
    let versions = detail(&d.out, "versions", None);
    assert!(versions.contains("the version was not read"), "{versions}");
    assert!(versions.ends_with(FIX), "{versions}");
    assert_eq!(versions.matches(FIX).count(), 1, "{versions}");
    for l in d.out.lines() {
        assert!(l.matches(FIX).count() <= 1, "{l}");
    }
}

/// Guard, green on the base too: a profile whose credential source fails is a sign-in matter, so its lines carry no such sentence, with one
/// backend or two.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1470_a_sign_in_that_failed_gets_no_fix_sentence() {
    let work = serve(Spec::healthy("111111111111", &[])).await;
    let spare = serve(Spec::healthy("222222222222", &[])).await;
    for (label, cfg, alias) in [
        (
            "i1470-failing-two",
            config(&[("default", &work, None), ("spare", &spare, Some(FAILING))]),
            Some("spare"),
        ),
        (
            "i1470-failing-one",
            config(&[("default", &spare, Some(FAILING))]),
            None,
        ),
    ] {
        let h = home_with_failing(label, &cfg);
        let d = ham(&h, &["doctor"]).await;
        println!("{}{}", d.out, d.err);
        assert_eq!(d.code, 1, "{}{}", d.out, d.err);
        let identity = detail(&d.out, "identity", alias);
        assert!(
            identity.starts_with(&format!("profile {FAILING}: ")),
            "{identity}"
        );
        assert!(!d.out.contains(FIX), "{}", d.out);
        assert!(!d.out.contains("awsProfile"), "{}", d.out);
    }
}

/// Guard, green on the base too: a backend whose gateway answers the identity call as an expired sign-in (an HTTP 403) is an answer of the
/// backend, never a profile that cannot be used, so no line carries the sentence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1470_an_expired_sign_in_answered_over_http_gets_no_fix_sentence() {
    let work = serve(Spec::healthy("111111111111", &[])).await;
    let lapsed = serve(Spec {
        expired: true,
        ..Spec::healthy("222222222222", &[])
    })
    .await;
    for (label, cfg, alias) in [
        (
            "i1470-expired-two",
            config(&[("default", &work, None), ("spare", &lapsed, None)]),
            Some("spare"),
        ),
        (
            "i1470-expired-one",
            config(&[("default", &lapsed, None)]),
            None,
        ),
    ] {
        let h = home(label, &cfg);
        let d = ham(&h, &["doctor"]).await;
        println!("{}{}", d.out, d.err);
        assert_eq!(d.code, 1, "{}{}", d.out, d.err);
        let identity = detail(&d.out, "identity", alias);
        assert!(
            identity.contains("403") || identity.contains("expired"),
            "{identity}"
        );
        assert!(!d.out.contains(FIX), "{}", d.out);
    }
}
