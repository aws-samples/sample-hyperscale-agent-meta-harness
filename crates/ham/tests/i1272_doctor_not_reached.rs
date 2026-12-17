//! Issue 1272, the rest after the live rerun: `ham doctor` with several backends prints no PASS for a backend it could not check. A backend
//! that cannot sign in, cannot be reached or ran out of time before its git-host line has its `git-host` and `provider-data-sharing` lines
//! as WARN with the cause its other lines name; a backend whose checks wrote the git-host line keeps `PASS git-host`, and a doctor with one
//! backend is unchanged.
#![allow(clippy::unwrap_used)]

use crate::stages::doctor::{Spec, closed_port, config, ham, home, lines_of, serve};
use ham::api::{Api, Retry};
use ham::backends::{Backends, BoxBuild, BuildFailure};
use ham::doctor::{DoctorTarget, checks_many, sharing_not_checked, stopped_cause};
use ham::http::{ControlPlane, Response, TransportError};
use ham_core::backends::BackendDef;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The profile a backend of these tests names that the AWS files of `stages::doctor::home` do not define (they define only `other`).
const UNDEFINED: &str = "nowhere";

/// The line of check `name` of `alias` in a plain doctor report.
fn line_of<'a>(out: &'a str, name: &str, alias: &str) -> &'a str {
    lines_of(out, alias)
        .into_iter()
        .find(|l| l.split(' ').nth(1) == Some(name))
        .unwrap_or_else(|| panic!("no {name} line of {alias}:\n{out}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1272_a_backend_that_cannot_sign_in_has_no_pass_line_and_warns_git_host_and_sharing() {
    let work = serve(Spec::healthy("111111111111", &["cc:hamh-e2e-work-a"])).await;
    let spare = serve(Spec::healthy("222222222222", &["cc:hamh-e2e-spare-a"])).await;
    let h = home(
        "notreached-signin",
        &config(&[("default", &work, None), ("spare", &spare, Some(UNDEFINED))]),
    );
    let d = ham(&h, &["doctor"]).await;
    println!("{}{}", d.out, d.err);
    assert_eq!(d.code, 1, "{}{}", d.out, d.err);
    let identity = line_of(&d.out, "identity", "spare");
    let cause = identity
        .split_once(&format!("profile {UNDEFINED}: "))
        .map(|(_, c)| c)
        .unwrap_or_else(|| panic!("the identity line names the profile: {identity}"));
    assert!(cause.contains("`nowhere` was not defined"), "{cause}");
    for name in ["git-host", "provider-data-sharing"] {
        let l = line_of(&d.out, name, "spare");
        assert!(
            l.starts_with("WARN "),
            "{name} of a backend not reached: {l}"
        );
        assert!(
            l.contains(cause),
            "{name} names the identity line's cause: {l}"
        );
    }
    assert!(
        line_of(&d.out, "git-host", "spare").contains("spare: not checked: "),
        "{}",
        d.out
    );
    assert!(
        line_of(&d.out, "provider-data-sharing", "spare")
            .contains("the Bedrock data retention mode was not read: "),
        "{}",
        d.out
    );
    for l in lines_of(&d.out, "spare") {
        assert!(
            !l.starts_with("PASS "),
            "no PASS for a backend not checked: {l}"
        );
    }
    assert!(
        line_of(&d.out, "git-host", "default").starts_with("PASS git-host default: cc: iam "),
        "{}",
        d.out
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1272_a_backend_at_a_closed_port_has_no_pass_line_and_warns_git_host_and_sharing() {
    let work = serve(Spec::healthy("111111111111", &["cc:hamh-e2e-work-a"])).await;
    let down = closed_port().await;
    let h = home(
        "notreached-closed",
        &config(&[("default", &work, None), ("lab", &down, None)]),
    );
    let d = ham(&h, &["doctor"]).await;
    println!("{}{}", d.out, d.err);
    assert_eq!(d.code, 1, "{}{}", d.out, d.err);
    for name in ["git-host", "provider-data-sharing"] {
        let l = line_of(&d.out, name, "lab");
        assert!(
            l.starts_with("WARN "),
            "{name} of a backend not reached: {l}"
        );
        assert!(l.contains("not reachable"), "{name}: {l}");
        assert!(l.contains(&down), "{name} names the endpoint: {l}");
        assert!(!l.contains("profile "), "{name} blames no profile: {l}");
    }
    for l in lines_of(&d.out, "lab") {
        assert!(
            !l.starts_with("PASS "),
            "no PASS for a backend not checked: {l}"
        );
    }
    assert!(
        line_of(&d.out, "git-host", "default").starts_with("PASS git-host default: cc: iam "),
        "{}",
        d.out
    );
}

/// Guard, green on the base too: a doctor with one backend at a closed port keeps its `PASS git-host` line, as the live acceptance judge of
/// an endpoint that cannot answer reads it; the change is for one backend among several.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1272_a_one_backend_doctor_at_a_closed_port_still_passes_git_host() {
    let down = closed_port().await;
    let h = home("notreached-one", &config(&[("default", &down, None)]));
    let d = ham(&h, &["doctor"]).await;
    println!("{}{}", d.out, d.err);
    assert_eq!(d.code, 1, "{}{}", d.out, d.err);
    assert!(
        d.out
            .lines()
            .any(|l| l.starts_with("PASS git-host cc: iam ")),
        "{}",
        d.out
    );
}

/// A stand-in backend: every call whose path is in `slow` waits a minute (far past the deadline of these tests); the others answer at once,
/// whoami with an identity and every other path with a 404.
struct Stand {
    slow: &'static [&'static str],
}

impl ControlPlane for Stand {
    async fn call(
        &self,
        _method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        if self.slow.contains(&path) {
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        let mut headers = BTreeMap::new();
        headers.insert("x-hamh-backend-version".to_string(), "5.05".to_string());
        let (status, body) = if path == "/v1/whoami" {
            (
                200,
                serde_json::json!({"principalArn": "arn:aws:sts::111111111111:assumed-role/A/b", "account": "111111111111"}),
            )
        } else {
            (
                404,
                serde_json::json!({"code": "not-found", "message": "no"}),
            )
        };
        Ok(Response {
            status,
            headers,
            body: body.to_string().into_bytes(),
        })
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Ok(Response::default())
    }
}

fn def(alias: &str) -> BackendDef {
    BackendDef {
        alias: alias.into(),
        api_endpoint: Some(format!("https://{alias}.example/direct")),
        region: None,
        aws_profile: Some(alias.into()),
        customer_content: false,
    }
}

fn target(alias: &str) -> DoctorTarget {
    DoctorTarget {
        alias: alias.into(),
        endpoint: format!("https://{alias}.example/direct"),
        profile: alias.into(),
    }
}

/// The checks of `work` (which answers every call at once) and `slow` (a stand-in whose calls of `paths` never answer in time), with a
/// 500 ms deadline for each backend.
async fn doctor_with_slow(paths: &'static [&'static str]) -> ham::doctor::Doctor {
    let planes: Arc<Mutex<BTreeMap<String, Stand>>> = Arc::new(Mutex::new(BTreeMap::from([
        ("work".to_string(), Stand { slow: &[] }),
        ("slow".to_string(), Stand { slow: paths }),
    ])));
    let factory = move |d: BackendDef| -> BoxBuild<Stand> {
        let r = planes.lock().unwrap().remove(&d.alias).ok_or(BuildFailure {
            text: "none".into(),
            credentials: false,
        });
        Box::pin(async move { r })
    };
    let aliases = ["work", "slow"];
    let b = Arc::new(
        Backends::connect(aliases.iter().map(|a| def(a)).collect(), None, factory)
            .await
            .unwrap(),
    );
    let api = Api::new(Arc::clone(&b)).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    let targets: Vec<DoctorTarget> = aliases.iter().map(|a| target(a)).collect();
    checks_many(&api, &targets, None, 0, Duration::from_millis(500)).await
}

fn git_host<'a>(d: &'a ham::doctor::Doctor, alias: &str) -> &'a ham::doctor::Check {
    d.checks
        .iter()
        .find(|c| c.name == "git-host" && c.detail.starts_with(&format!("{alias}: ")))
        .unwrap_or_else(|| panic!("no git-host line of {alias}: {:#?}", d.checks))
}
#[tokio::test]
async fn i1272_a_backend_that_never_answers_in_time_warns_git_host_and_sharing_with_the_deadline() {
    let d = doctor_with_slow(&["/v1/whoami"]).await;
    let slow = git_host(&d, "slow");
    assert_eq!(slow.level(), "warn", "{slow:?}");
    assert!(slow.detail.starts_with("slow: not checked: "), "{slow:?}");
    assert!(slow.detail.contains("no answer in 500 ms"), "{slow:?}");
    assert!(!slow.detail.contains("profile "), "{slow:?}");
    for c in d.checks.iter().filter(|c| c.detail.starts_with("slow: ")) {
        assert_ne!(
            c.level(),
            "pass",
            "no PASS for a backend not checked: {c:?}"
        );
    }
    let work = git_host(&d, "work");
    assert_eq!(work.level(), "pass", "{work:?}");
    // The provider-data-sharing line the Doctor arm gives such a backend: from the cause its checks stopped at, as advice.
    let cause = stopped_cause(&d, "slow").unwrap_or_else(|| panic!("{:#?}", d.checks));
    assert!(cause.contains("no answer in 500 ms"), "{cause}");
    for on in [false, true] {
        let sharing = sharing_not_checked(on, &cause);
        assert_eq!(sharing.level(), "warn", "{sharing:?}");
        assert!(sharing.pass, "advice, never a failure: {sharing:?}");
        assert!(
            sharing
                .detail
                .contains("the Bedrock data retention mode was not read: no answer in 500 ms"),
            "{sharing:?}"
        );
    }
}

/// A backend that answered its identity call and ran out of time on the catalog call, before its git-host line was written: `timed_out`
/// writes that line as the same WARN, which names the call still waiting, and the identity line it got keeps its PASS.
#[tokio::test]
async fn i1272_a_backend_timed_out_before_git_host_warns_git_host_with_the_call_waiting() {
    let d = doctor_with_slow(&["/v1/models"]).await;
    let slow = git_host(&d, "slow");
    assert_eq!(slow.level(), "warn", "{slow:?}");
    assert!(slow.detail.starts_with("slow: not checked: "), "{slow:?}");
    assert!(slow.detail.contains("no answer in 500 ms"), "{slow:?}");
    assert!(slow.detail.contains("GET /v1/models"), "{slow:?}");
    assert!(
        d.checks
            .iter()
            .any(|c| c.name == "identity" && c.level() == "pass" && c.detail.starts_with("slow: ")),
        "{:#?}",
        d.checks
    );
}

/// Guard, green on the base too: a backend that answered and ran out of time after its git-host line was written was reached, and its
/// `PASS git-host` line stays.
#[tokio::test]
async fn i1272_a_backend_that_runs_out_of_time_after_git_host_keeps_pass_git_host() {
    let d = doctor_with_slow(&["/v1/repos"]).await;
    let slow = git_host(&d, "slow");
    assert_eq!(slow.level(), "pass", "{slow:?}");
    assert!(slow.detail.starts_with("slow: cc: iam "), "{slow:?}");
    assert!(
        d.checks.iter().any(|c| c.name == "allowlist"
            && !c.pass
            && c.detail.starts_with("slow: ")
            && c.detail.contains("no answer in 500 ms")),
        "{:#?}",
        d.checks
    );
}
