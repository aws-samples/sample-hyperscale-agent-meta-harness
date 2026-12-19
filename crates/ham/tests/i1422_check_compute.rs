//! Issue 1422: `ham "<prompt>" --repo <repo> --direct --check --compute instances`, as a script runs it, against the loopback stage. A stage
//! without an Instances worker runtime refuses the check with the start's own 422 `compute-unavailable`: `ham` exits 1, standard error names the
//! code and the start's sentence, `--json` prints one error object with the code and the status, and nothing but the check is posted. A stage
//! with the runtime says admissible and `ham` exits 0.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use std::path::Path;
use std::process::Output;
use std::time::Duration;
use support::{AKID, Fake, REGION, SECRET, TOKEN};

/// A model this client lists as selectable, by its full id.
const MODEL: &str = "us.openai.gpt-6.1-sol";
const REPO: &str = "cc:hamh-e2e-hamh";
/// The start's sentence for a stage without an Instances runtime.
const SENTENCE: &str = "this stage has no Instances worker runtime; start the run with --compute microvm, or set run.compute to microvm or auto";
/// The last line of a check that the stage answered with its reasons.
const LAST_LINE: &str =
    "nothing was started: a start of this line is checked again when it is sent";

/// A temp HOME with `~/.config/ham/config.toml` naming the fake, and a `credential_process` profile that prints the test stand-ins. The
/// guard removes it when the test ends (issue 1415).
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

/// The program with `args`, as a script runs it (no terminal), ended after 60 s.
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

fn check_args(extra: &[&'static str]) -> Vec<&'static str> {
    let mut a = vec![
        "Print the Python version",
        "--repo",
        REPO,
        "--direct",
        "--model",
        MODEL,
        "--no-rules",
        "--check",
        "--compute",
        "instances",
    ];
    a.extend_from_slice(extra);
    a
}

/// The stage with the repository on its allowlist, with or without an Instances runtime.
async fn stage(runtime: bool) -> std::sync::Arc<Fake> {
    let fake = Fake::start_with(false).await;
    fake.mem.allow_repo(REPO);
    fake.mem.inner.lock().unwrap().instances_runtime = runtime;
    fake
}

/// Nothing that starts, uploads or switches was sent: the only POST is the check, and nothing was written.
fn only_the_check_was_posted(fake: &Fake, o: &Output) {
    let g = fake.mem.inner.lock().unwrap();
    let posts: Vec<String> = g
        .seen
        .iter()
        .filter(|s| s.method != "GET")
        .map(|s| format!("{} {}", s.method, s.path))
        .collect();
    assert_eq!(
        posts,
        vec!["POST /v1/direct/runs/check".to_string()],
        "{}",
        said(o)
    );
    assert!(g.runs.is_empty(), "no run record: {:?}", g.runs.keys());
    assert!(g.idem.is_empty(), "no idempotency claim");
    assert!(g.started.is_empty(), "no execution");
    assert!(g.blobs.is_empty(), "no object");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1422_a_check_of_instances_on_a_stage_without_the_runtime_exits_1_with_compute_unavailable()
 {
    let fake = stage(false).await;
    let root = home(&fake, "i1422-no-runtime");
    let o = ham(&root, &check_args(&[])).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(err.contains("compute-unavailable"), "{}", said(&o));
    assert!(err.contains(SENTENCE), "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(!out.contains("admissible"), "{}", said(&o));
    assert!(!out.contains(LAST_LINE), "{}", said(&o));
    only_the_check_was_posted(&fake, &o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1422_the_json_check_prints_one_error_object_with_the_starts_code() {
    let fake = stage(false).await;
    let root = home(&fake, "i1422-json");
    let o = ham(&root, &check_args(&["--json"])).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(out.lines().count(), 1, "one line\n{}", said(&o));
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["error"]["code"], "compute-unavailable", "{v}");
    assert_eq!(v["error"]["httpStatus"], 422, "{v}");
    assert_eq!(v["error"]["message"], SENTENCE, "{v}");
    only_the_check_was_posted(&fake, &o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1422_a_check_of_instances_on_a_stage_with_the_runtime_is_admissible() {
    // Passes at the base too: the check said admissible before the fix; it guards that the shared rule keeps it so.
    let fake = stage(true).await;
    let root = home(&fake, "i1422-runtime");
    let o = ham(&root, &check_args(&[])).await;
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
