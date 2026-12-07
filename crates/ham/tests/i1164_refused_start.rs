//! Issue 1164: `ham` as a script runs it, against the fake stage. A start for a CodeCommit repository that the stage has not allowed is refused
//! by the stage before any run exists, and `ham` says so on the start line, `blocked: <the stage's sentence>`, with the code of a blocked run
//! (12) and not the 10 of an active one, also with `--no-follow`. With the entry the same start prints its run and returns 10.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;
use support::{AKID, Fake, REGION, SECRET, TOKEN};

const REPO: &str = "cc:hamh-e2e-hamh";
const LINE: &str = "blocked: refused: cc:hamh-e2e-hamh is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:hamh-e2e-hamh`";

/// A model this client lists as selectable, by its full id.
const MODEL: &str = "us.openai.gpt-6.1-sol";

/// A temp HOME with `~/.config/ham/config.toml` naming the fake, and a `credential_process` profile that prints the test stand-ins.
fn home(fake: &Fake, label: &str) -> PathBuf {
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
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {}\n",
            script.display(),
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

fn args(extra: &[&'static str]) -> Vec<&'static str> {
    let mut a = vec![
        "Build the backlog item",
        "--repo",
        REPO,
        "--direct",
        "--model",
        MODEL,
        "--no-rules",
        "--no-follow",
    ];
    a.extend_from_slice(extra);
    a
}

fn allow(fake: &Fake, target: &str) {
    fake.mem.inner.lock().unwrap().allow.insert(
        target.into(),
        harness_protocol::store::RepoAllowItem {
            target: target.parse().unwrap(),
            added_by: support::ME.into(),
            added_at: "2026-12-05T19:37:43Z".into(),
        },
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1164_a_no_follow_start_for_a_repository_outside_the_allowlist_prints_blocked_and_is_not_active()
 {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1164-refused");
    let o = ham(&root, &args(&[])).await;
    assert_eq!(
        o.status.code(),
        Some(12),
        "the code of a blocked start\n{}",
        said(&o)
    );
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(out.trim_end(), LINE, "the start line\n{}", said(&o));
    assert!(!out.contains("started run"), "{}", said(&o));
    let g = fake.mem.inner.lock().unwrap();
    assert!(g.runs.is_empty(), "no run record: {:?}", g.runs.keys());
    assert!(g.started.is_empty(), "no execution");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1164_the_json_start_line_of_a_refused_start_says_blocked_with_the_reason_and_no_run() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1164-refused-json");
    let o = ham(&root, &args(&["--json"])).await;
    assert_eq!(o.status.code(), Some(12), "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(out.lines().count(), 1, "one line\n{}", said(&o));
    let line: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(line["status"], "blocked", "{line}");
    assert_eq!(line["code"], "repo-not-allowed", "{line}");
    assert_eq!(
        line["blocked"]["reason"],
        LINE.trim_start_matches("blocked: "),
        "{line}"
    );
    assert!(line.get("runId").is_none(), "no run: {line}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1164_with_the_entry_the_same_start_prints_its_run_and_returns_the_code_of_an_active_run()
{
    let fake = Fake::start_with(false).await;
    allow(&fake, REPO);
    let root = home(&fake, "i1164-allowed");
    let o = ham(&root, &args(&[])).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.starts_with("started run "), "{}", said(&o));
    assert_eq!(fake.mem.inner.lock().unwrap().runs.len(), 1);
}
