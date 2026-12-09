//! Issue 1197: an Instances session cannot run bubblewrap or make a user namespace, and nothing said so when a run started there. A
//! direct start whose request asks for the Instances machine (`--compute instances` or `run.compute = "instances"`) prints one notice on
//! stderr, in the plain and the `--json` form alike: what the session cannot run (Docker, a user namespace for a sandbox such as
//! bubblewrap, a user switch) and that such checks are NOT RUN lines. stdout of `--json` is the start line it always was; `microvm` and
//! `auto` print none. The real `ham` program runs against the stand-in stage, here with an Instances worker runtime.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use support::{AKID, Fake, REGION, SECRET, TOKEN};

/// A home for the real `ham` program: a config that names the stand-in stage, a `credential_process` profile and `extra` lines.
fn home(fake: &Fake, label: &str, extra: &str) -> PathBuf {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join(".config/ham")).unwrap();
    std::fs::create_dir_all(root.join("downloads")).unwrap();
    std::fs::write(
        root.join(".config/ham/config.toml"),
        format!(
            "configVersion = 1\napiEndpoint = \"{}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n{extra}",
            fake.endpoint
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
            "[profile ham-test]\ncredential_process = {}\nregion = {REGION}\n",
            script.display()
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    root
}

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
        .output()
        .await
        .unwrap()
}

/// The stand-in stage with an Instances worker runtime.
async fn instances_stage() -> std::sync::Arc<Fake> {
    let fake = Fake::start_with(false).await;
    fake.mem.inner.lock().unwrap().instances_runtime = true;
    fake
}

fn start<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut a = vec![
        "Add a function",
        "--s3-only",
        "--direct",
        "--no-rules",
        "--no-follow",
    ];
    a.extend(extra);
    a
}

/// The lines of stderr that are the Instances notice.
fn notices(err: &str) -> Vec<&str> {
    err.lines()
        .filter(|l| l.contains("bubblewrap") || l.contains("user namespace"))
        .collect()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1197_an_instances_start_says_once_on_stderr_what_the_session_cannot_run() {
    let fake = instances_stage().await;
    let root = home(&fake, "i1197-plain", "");
    let o = ham(&root, &start(&["--compute", "instances"])).await;
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(10), "{out}\n{err}");
    assert!(out.starts_with("started run "), "{out}\n{err}");
    let found = notices(&err);
    assert_eq!(found.len(), 1, "one notice:\n{err}");
    let line = found[0];
    for needle in [
        "Instances",
        "Docker",
        "user namespace",
        "bubblewrap",
        "user switch",
        "NOT RUN",
    ] {
        assert!(line.contains(needle), "{needle:?}: {line}");
    }
    assert!(
        !out.contains("bubblewrap"),
        "the notice is on stderr: {out}"
    );
    assert_eq!(harness_protocol::direct::banned_claim_word(line), None);
    // One plain line of fixed words: ASCII, short, engine-neutral, and it names the way to a machine that has Docker.
    assert!(line.is_ascii() && line.chars().count() <= 300, "{line}");
    assert!(line.contains("--compute microvm"), "{line}");
    for engine_word in ["Cline", "OpenCode"] {
        assert!(!line.contains(engine_word), "{line}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1197_the_json_start_keeps_its_stdout_and_says_the_notice_on_stderr() {
    let fake = instances_stage().await;
    let root = home(&fake, "i1197-json", "");
    let o = ham(&root, &start(&["--compute", "instances", "--json"])).await;
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(10), "{out}\n{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 1, "stdout is the start line alone: {out}");
    let first: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(first["compute"], "instances", "{first}");
    assert_eq!(first["status"], "active", "{first}");
    for key in first.as_object().unwrap().keys() {
        assert!(
            [
                "runId",
                "status",
                "idempotencyKey",
                "model",
                "modelSource",
                "compute"
            ]
            .contains(&key.as_str()),
            "a new member on stdout: {key} in {first}"
        );
    }
    assert_eq!(notices(&err).len(), 1, "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1197_run_compute_instances_in_the_file_says_it_too_and_microvm_and_auto_say_nothing() {
    let fake = instances_stage().await;
    let root = home(&fake, "i1197-file", "\n[run]\ncompute = \"instances\"\n");
    let o = ham(&root, &start(&[])).await;
    assert_eq!(o.status.code(), Some(10), "{}", text(&o.stderr));
    assert_eq!(notices(&text(&o.stderr)).len(), 1, "{}", text(&o.stderr));
    // `auto` with a list of container signals sends the member `compute` with the mode `auto`: no notice either.
    for extra in [
        &["--compute", "microvm", "--json"][..],
        &["--compute", "auto", "--json"][..],
        &["--compute", "auto", "--container-signals", "none", "--json"][..],
    ] {
        let mode = extra.join(" ");
        let o = ham(&root, &start(extra)).await;
        let err = text(&o.stderr);
        assert_eq!(o.status.code(), Some(10), "{mode}: {err}");
        assert_eq!(notices(&err), Vec::<&str>::new(), "{mode}: {err}");
    }
}
