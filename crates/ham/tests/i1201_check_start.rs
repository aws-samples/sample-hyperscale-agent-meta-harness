//! Issue 1201: `ham "<prompt>" <target> --direct --check`, as a script runs it, against the fake stage. The check sends one
//! `POST /v1/direct/runs/check` and nothing that starts a run: it prints the target with `admissible` or `refused`, one line for each reason the
//! stage gave, the lines of what `--repo` would get for a `--new-repo` name outside the forms, and a last line that says nothing was started.
//! It exits 0 for admissible and 1 for refused; `--json` prints the stage's answer on one line. A stage that predates the route is named with
//! `ham update`, and nothing else is sent.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use std::path::Path;
use std::process::Output;
use std::sync::atomic::Ordering;
use std::time::Duration;
use support::{AKID, Fake, REGION, SECRET, TOKEN};

const RULE: &str = "refused: cc:my-app is outside the hamh-e2e- prefix; the stage owner can allow it with ./setup.sh --update --repo-name 'my-app,hamh-e2e-*'";
const OFF_LIST: &str = "refused: cc:my-app is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:my-app`";
/// The last line of a check: nothing was started, and a start asks again.
const LAST_LINE: &str =
    "nothing was started: a start of this line is checked again when it is sent";
const FORK_OFF_LIST: &str = "refused: cc:hamh-e2e-cline-fork is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:hamh-e2e-cline-fork`";

/// A model this client lists as selectable, by its full id.
const MODEL: &str = "us.openai.gpt-6.1-sol";

/// A temp HOME with `~/.config/ham/config.toml` naming the fake, and a `credential_process` profile that prints the test stand-ins.
fn home(fake: &Fake, label: &str) -> support::Scratch {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join(".config/ham")).unwrap();
    std::fs::write(
        root.join(".config/ham/config.toml"),
        format!(
            "apiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint, REGION
        ),
    )
    .unwrap();
    let script = root.join("creds.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho '{{\"Version\": 1, \"AccessKeyId\": \"{AKID}\", \"SecretAccessKey\": \"{SECRET}\", \"SessionToken\": \"{TOKEN}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}'\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {}\n",
            crate::support::script::shell_line(&script),
            REGION
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    std::fs::create_dir_all(root.join("downloads")).unwrap();
    root
}

/// The program with `args`, as a script runs it (no terminal), ended after 60 s: a command that follows a run that never ends would hang.
async fn ham(root: &Path, args: &[&str]) -> Output {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ham"));
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
            cmd.env(k, v);
        }
    }
    cmd.args(args)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("TMPDIR", root)
        .env("HOME", root)
        .env("HAMH_DOWNLOAD_DIR", root.join("downloads"))
        .env("AWS_CONFIG_FILE", root.join("aws-config"))
        .env("AWS_SHARED_CREDENTIALS_FILE", root.join("aws-credentials"))
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .expect("the command did not return within 60 s")
        .unwrap()
}

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn check_args(target: &[&'static str], extra: &[&'static str]) -> Vec<&'static str> {
    let mut a = vec!["Build the backlog item"];
    a.extend_from_slice(target);
    a.extend_from_slice(&["--direct", "--model", MODEL, "--no-rules", "--check"]);
    a.extend_from_slice(extra);
    a
}

/// The `/v1` requests the fake saw, as `METHOD path`.
fn sent(fake: &Fake) -> Vec<String> {
    fake.mem
        .inner
        .lock()
        .unwrap()
        .seen
        .iter()
        .filter(|s| s.path.starts_with("/v1/"))
        .map(|s| format!("{} {}", s.method, s.path))
        .collect()
}

/// Nothing that starts, uploads or switches was sent: the only POST is the check.
fn only_the_check_was_posted(fake: &Fake, o: &Output) {
    let posts: Vec<String> = sent(fake)
        .into_iter()
        .filter(|s| !s.starts_with("GET "))
        .collect();
    assert_eq!(
        posts,
        vec!["POST /v1/direct/runs/check".to_string()],
        "{}",
        said(o)
    );
    let g = fake.mem.inner.lock().unwrap();
    // No object was put either: an upload is a PUT outside `/v1`.
    let puts: Vec<&String> = g
        .seen
        .iter()
        .filter(|s| s.method != "GET")
        .map(|s| &s.path)
        .filter(|p| !p.starts_with("/v1/"))
        .collect();
    assert!(puts.is_empty(), "{puts:?}\n{}", said(o));
    assert!(g.runs.is_empty(), "no run record: {:?}", g.runs.keys());
    assert!(g.idem.is_empty(), "no idempotency claim");
    assert!(g.started.is_empty(), "no execution");
    assert!(g.blobs.is_empty(), "no object");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1201_a_refused_check_prints_a_line_per_reason_exits_1_and_starts_nothing() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1201-refused");
    let o = ham(&root, &check_args(&["--repo", "cc:my-app"], &[])).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines.first().copied(),
        Some("cc:my-app: refused"),
        "{}",
        said(&o)
    );
    assert!(lines.iter().any(|l| l.ends_with(RULE)), "{}", said(&o));
    assert!(lines.iter().any(|l| l.ends_with(OFF_LIST)), "{}", said(&o));
    let rule_at = lines.iter().position(|l| l.ends_with(RULE)).unwrap();
    let list_at = lines.iter().position(|l| l.ends_with(OFF_LIST)).unwrap();
    assert!(rule_at < list_at, "the start's order\n{}", said(&o));
    assert_eq!(lines.last().copied(), Some(LAST_LINE), "{}", said(&o));
    assert!(!out.contains("started run"), "{}", said(&o));
    only_the_check_was_posted(&fake, &o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1201_an_admissible_check_exits_0_and_starts_nothing() {
    let fake = Fake::start_with(false).await;
    fake.mem.allow_repo("cc:hamh-e2e-hamh");
    let root = home(&fake, "i1201-admissible");
    let o = ham(&root, &check_args(&["--repo", "cc:hamh-e2e-hamh"], &[])).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(
        out.lines().next(),
        Some("cc:hamh-e2e-hamh: admissible"),
        "{}",
        said(&o)
    );
    assert_eq!(out.lines().last(), Some(LAST_LINE), "{}", said(&o));
    only_the_check_was_posted(&fake, &o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1201_a_new_repo_check_names_the_form_and_what_repo_would_get() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1201-new-repo");
    let o = ham(
        &root,
        &check_args(&["--new-repo", "cc:hamh-e2e-cline-fork"], &[]),
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let form = harness_protocol::target::new_repo_refusal("hamh-e2e-cline-fork").unwrap();
    assert!(out.lines().any(|l| l.ends_with(&form)), "{}", said(&o));
    assert!(
        out.lines().any(|l| l.ends_with(FORK_OFF_LIST)),
        "{}",
        said(&o)
    );
    assert!(
        out.contains("--repo cc:hamh-e2e-cline-fork"),
        "{}",
        said(&o)
    );
    only_the_check_was_posted(&fake, &o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1201_the_json_check_prints_the_stages_answer_on_one_line() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1201-json");
    let o = ham(&root, &check_args(&["--repo", "cc:my-app"], &["--json"])).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(out.lines().count(), 1, "one line\n{}", said(&o));
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["admissible"], false, "{v}");
    assert_eq!(v["target"]["repo"], "cc:my-app", "{v}");
    assert_eq!(v["reasons"][0]["message"], RULE, "{v}");
    assert_eq!(v["reasons"][1]["message"], OFF_LIST, "{v}");
    only_the_check_was_posted(&fake, &o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1201_a_stage_without_the_route_is_named_with_ham_update_and_nothing_else_is_sent() {
    let fake = Fake::start_with(false).await;
    fake.faults.check_missing.store(true, Ordering::SeqCst);
    let root = home(&fake, "i1201-older");
    let o = ham(&root, &check_args(&["--repo", "cc:my-app"], &[])).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(err.contains("ham update"), "{}", said(&o));
    assert!(err.contains("predates"), "{}", said(&o));
    assert!(
        String::from_utf8_lossy(&o.stdout).trim().is_empty(),
        "{}",
        said(&o)
    );
    only_the_check_was_posted(&fake, &o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1201_a_404_of_the_checks_own_answer_is_not_taken_for_a_stage_without_the_route() {
    // A `--after` run the caller does not own is the start's own 404 ("no run ... for this caller"), not the 404 of a stage that predates the route.
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1201-after");
    let o = ham(
        &root,
        &check_args(&["--s3-only"], &["--after", "01M5A2R7K3C9XJ4D8E6FQ0WT1N"]),
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(err.contains("for this caller"), "{}", said(&o));
    assert!(!err.contains("predates"), "{}", said(&o));
    only_the_check_was_posted(&fake, &o);
}

// ---- issue 1336: a missing base branch ------------------------------------------------------------------------------------------------

/// The query of the check `ham` sent.
fn check_query(fake: &Fake) -> String {
    fake.mem
        .inner
        .lock()
        .unwrap()
        .seen
        .iter()
        .find(|s| s.path == "/v1/direct/runs/check")
        .map(|s| s.query.clone())
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1336_the_check_sends_the_query_word_and_names_a_missing_base_branch() {
    let fake = Fake::start_with(false).await;
    fake.mem.allow_repo("cc:hamh-e2e-hamh");
    fake.mem
        .inner
        .lock()
        .unwrap()
        .missing_bases
        .push("hamh-e2e-hamh release/2".into());
    let root = home(&fake, "i1336-base");
    let o = ham(
        &root,
        &check_args(&["--repo", "cc:hamh-e2e-hamh"], &["--base", "release/2"]),
    )
    .await;
    assert_eq!(check_query(&fake), "baseRef=1", "{}", said(&o));
    assert_eq!(
        o.status.code(),
        Some(1),
        "a refusal's exit code\n{}",
        said(&o)
    );
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(
        out.lines().next(),
        Some("cc:hamh-e2e-hamh: refused"),
        "{}",
        said(&o)
    );
    assert!(
        out.lines()
            .any(|l| l == "  baseRef refs/heads/release/2 does not exist in cc:hamh-e2e-hamh"),
        "{}",
        said(&o)
    );
    assert_eq!(out.lines().last(), Some(LAST_LINE), "{}", said(&o));
    // No holder hints: a missing base is no allowlist refusal.
    assert!(
        !String::from_utf8_lossy(&o.stderr).contains("allowlist"),
        "{}",
        said(&o)
    );
    only_the_check_was_posted(&fake, &o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1336_the_json_check_shows_the_rule_base_ref() {
    let fake = Fake::start_with(false).await;
    fake.mem.allow_repo("cc:hamh-e2e-hamh");
    fake.mem
        .inner
        .lock()
        .unwrap()
        .missing_bases
        .push("hamh-e2e-hamh release/2".into());
    let root = home(&fake, "i1336-json");
    let o = ham(
        &root,
        &check_args(
            &["--repo", "cc:hamh-e2e-hamh"],
            &["--base", "release/2", "--json"],
        ),
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let v: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&o.stdout).trim()).unwrap();
    assert_eq!(v["reasons"][0]["rule"], "base-ref", "{v}");
}

#[test]
fn i1336_a_base_ref_reason_is_no_allowlist_refusal_and_check_lines_prints_its_sentence() {
    use harness_protocol::api::v1::{StartCheckReason, StartCheckResponse, StartCheckRule};
    let answer = StartCheckResponse {
        target: harness_protocol::target::RunTarget::Repo {
            repo: "cc:hamh-e2e-hamh".parse().unwrap(),
        },
        admissible: false,
        reasons: vec![StartCheckReason {
            rule: StartCheckRule::BaseRef,
            message: "baseRef refs/heads/release/2 does not exist in cc:hamh-e2e-hamh".into(),
        }],
        as_repo: None,
    };
    assert!(!ham::cli::refused_for_repo(&answer));
    assert_eq!(
        ham::cli::check_lines(&answer),
        vec![
            "cc:hamh-e2e-hamh: refused".to_string(),
            "  baseRef refs/heads/release/2 does not exist in cc:hamh-e2e-hamh".to_string(),
            LAST_LINE.to_string(),
        ]
    );
}
