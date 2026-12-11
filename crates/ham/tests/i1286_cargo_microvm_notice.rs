//! Issue 1286: a Rust build can fill the microVM's session storage of about 1 GB, and the session then sends no record of its end. A
//! direct start whose request asks for the microVM (`--compute microvm` or `run.compute = "microvm"`) and whose `--test-command` file
//! has a line that runs `cargo` (read by the rule of a `runs cargo` container signal) prints one notice on stderr, in the plain and the
//! `--json` form alike: what may not fit, the line it found and `--compute instances`. It never refuses the start; stdout of `--json` is
//! the start line alone. An Instances start, a start with no test command and a file whose lines run no `cargo` print none. The real `ham`
//! program runs against the stand-in stage.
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

/// The stand-in stage with an Instances worker runtime beside the microVM.
async fn stage() -> std::sync::Arc<Fake> {
    let fake = Fake::start_with(false).await;
    fake.mem.inner.lock().unwrap().instances_runtime = true;
    fake
}

/// The start arguments, with the test command file `file` when given.
fn start<'a>(file: Option<&'a str>, extra: &[&'a str]) -> Vec<&'a str> {
    let mut a = vec![
        "Add a function",
        "--s3-only",
        "--direct",
        "--no-rules",
        "--no-follow",
    ];
    if let Some(f) = file {
        a.extend(["--test-command", f]);
    }
    a.extend(extra);
    a
}

/// Writes a test command file under `root` and gives its path.
fn command_file(root: &Path, name: &str, body: &str) -> String {
    let path = root.join(name);
    std::fs::write(&path, body).unwrap();
    path.display().to_string()
}

/// The lines of stderr that are the notice of issue 1286.
fn notices(err: &str) -> Vec<&str> {
    err.lines()
        .filter(|l| l.contains("--compute instances") || l.contains("about 1 GB"))
        .collect()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1286_a_microvm_start_whose_test_command_runs_cargo_says_so_once_on_stderr() {
    let fake = stage().await;
    let root = home(&fake, "i1286-plain", "");
    let file = command_file(&root, "tests.txt", "# the crate\ncargo nextest run -p x\n");
    let o = ham(&root, &start(Some(&file), &["--compute", "microvm"])).await;
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(
        o.status.code(),
        Some(10),
        "the start is not refused: {out}\n{err}"
    );
    assert!(out.starts_with("started run "), "{out}\n{err}");
    let found = notices(&err);
    assert_eq!(
        found.len(),
        1,
        "TRIGGER PRESENT: one notice on stderr:\n{err}"
    );
    let line = found[0];
    assert!(line.starts_with("ham: "), "{line}");
    for needle in [
        "cargo nextest run -p x",
        "--compute instances",
        "about 1 GB",
        "microVM",
    ] {
        assert!(line.contains(needle), "{needle:?}: {line}");
    }
    assert!(
        !out.contains("--compute instances"),
        "the notice is on stderr: {out}"
    );
    assert_eq!(harness_protocol::direct::banned_claim_word(line), None);
    assert!(line.chars().count() <= 400, "{line}");
    for engine_word in ["Cline", "OpenCode"] {
        assert!(!line.contains(engine_word), "{line}");
    }
    // The request is the one it would be without the notice: the stage got the file's text and the machine asked for.
    let run_id = out.trim().strip_prefix("started run ").unwrap().to_string();
    let body = fake.mem.stored_request_of(&run_id);
    assert_eq!(
        body["testCommand"], "# the crate\ncargo nextest run -p x\n",
        "{body}"
    );
    assert_eq!(body["compute"]["mode"], "microvm", "{body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1286_the_json_start_keeps_its_stdout_and_says_the_notice_on_stderr() {
    let fake = stage().await;
    let root = home(&fake, "i1286-json", "");
    let file = command_file(&root, "tests.txt", "cargo nextest run -p x\n");
    let o = ham(
        &root,
        &start(Some(&file), &["--compute", "microvm", "--json"]),
    )
    .await;
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(10), "{out}\n{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 1, "stdout is the start line alone: {out}");
    let first: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(first["compute"], "microvm", "{first}");
    assert_eq!(notices(&err).len(), 1, "TRIGGER PRESENT: {err}");
    assert!(notices(&err)[0].contains("cargo nextest run -p x"), "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1286_every_form_of_a_cargo_line_counts_and_run_compute_microvm_too() {
    let fake = stage().await;
    let root = home(&fake, "i1286-forms", "\n[run]\ncompute = \"microvm\"\n");
    for (i, (body, shown)) in [
        ("/usr/bin/cargo test\n", "/usr/bin/cargo test"),
        ("setup: cargo fetch\npytest -q\n", "setup: cargo fetch"),
        ("cd a && cargo test\n", "cd a && cargo test"),
    ]
    .into_iter()
    .enumerate()
    {
        let file = command_file(&root, &format!("t{i}.txt"), body);
        let o = ham(&root, &start(Some(&file), &["--json"])).await;
        let err = text(&o.stderr);
        assert_eq!(o.status.code(), Some(10), "{body:?}: {err}");
        let found = notices(&err);
        assert_eq!(found.len(), 1, "TRIGGER PRESENT: {body:?}: {err}");
        assert!(found[0].contains(shown), "{body:?}: {}", found[0]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1286_no_cargo_line_an_instances_start_or_no_test_command_say_nothing() {
    let fake = stage().await;
    let root = home(&fake, "i1286-none", "");
    let name_only = command_file(&root, "name.txt", "tests/cargo_check.py\n");
    let comment = command_file(&root, "comment.txt", "# cargo test\npytest -q\n");
    let cargo = command_file(&root, "cargo.txt", "cargo test\n");
    for (what, args) in [
        (
            "a file name",
            start(Some(&name_only), &["--compute", "microvm"]),
        ),
        (
            "a comment",
            start(Some(&comment), &["--compute", "microvm"]),
        ),
        (
            "an instances start",
            start(Some(&cargo), &["--compute", "instances"]),
        ),
        ("no test command", start(None, &["--compute", "microvm"])),
        ("no compute", start(Some(&cargo), &[])),
        ("auto", start(Some(&cargo), &["--compute", "auto"])),
        // `auto` with a list of container signals sends the member `compute` with the mode `auto`: still no notice.
        (
            "auto with signals",
            start(
                Some(&cargo),
                &["--compute", "auto", "--container-signals", "none"],
            ),
        ),
    ] {
        let o = ham(&root, &args).await;
        let err = text(&o.stderr);
        assert_eq!(o.status.code(), Some(10), "{what}: {err}");
        assert_eq!(notices(&err), Vec::<&str>::new(), "{what}: {err}");
    }
}
