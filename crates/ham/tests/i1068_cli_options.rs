//! Issues 1068 and 1079: the `ham` program as a script runs it, against the fake stage. A start with `--no-follow` prints its line and
//! returns with the code of an active run (10) while the run goes on; `ham watch <runId> --once` prints one line and returns with the
//! code of the run's state; `ham watch <runId> --no-download` follows a delivered run to its end and leaves the download folder empty.
//! Without the options the same commands follow the run and download its zip, as before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;
use support::{AKID, Fake, REGION, SECRET, TOKEN};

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

/// The requests that read a run's events.
fn event_reads(fake: &Fake, run: &str) -> usize {
    fake.mem
        .seen()
        .iter()
        .filter(|s| s.method == "GET" && s.path.contains(run) && s.path.contains("events"))
        .count()
}

fn downloaded(root: &Path) -> Vec<String> {
    std::fs::read_dir(root.join("downloads"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1068_a_start_with_no_follow_returns_after_its_line_while_the_run_goes_on() {
    // No autopilot: the run the fake stage starts stays active, so a start that followed it would not return.
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1068-no-follow");
    let o = ham(
        &root,
        &[
            "Write one file",
            "--s3-only",
            "--direct",
            "--model",
            MODEL,
            "--no-rules",
            "--no-follow",
            "--json",
        ],
    )
    .await;
    assert_eq!(
        o.status.code(),
        Some(10),
        "the code of an active run\n{}",
        said(&o)
    );
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(out.lines().count(), 1, "the start line alone\n{}", said(&o));
    let line: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    let run = line["runId"].as_str().unwrap().to_string();
    assert_eq!(line["status"], "active", "{line}");
    assert_eq!(
        event_reads(&fake, &run),
        0,
        "nothing follows the run\n{}",
        said(&o)
    );
    assert!(downloaded(&root).is_empty(), "{:?}", downloaded(&root));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1079_watch_once_prints_one_line_and_returns_the_code_of_the_runs_state() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1079-once");
    let o = ham(
        &root,
        &[
            "Write one file",
            "--s3-only",
            "--direct",
            "--model",
            MODEL,
            "--no-rules",
            "--no-follow",
            "--json",
        ],
    )
    .await;
    let line: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&o.stdout).trim()).unwrap();
    let run = line["runId"].as_str().unwrap().to_string();
    let o = ham(&root, &["watch", &run, "--once", "--json"]).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(out.lines().count(), 1, "{}", said(&o));
    let view: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(view["run"]["runId"], run.as_str(), "{view}");
    // The run delivers; the same read now returns the code of a complete run and still downloads nothing.
    fake.mem.complete_run(&run, true);
    let o = ham(&root, &["watch", &run, "--once"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert_eq!(
        String::from_utf8_lossy(&o.stdout).lines().count(),
        1,
        "{}",
        said(&o)
    );
    assert!(downloaded(&root).is_empty(), "{:?}", downloaded(&root));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1068_watch_no_download_follows_to_the_end_and_downloads_nothing_while_a_plain_watch_downloads()
 {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i1068-no-download");
    let o = ham(
        &root,
        &[
            "Write one file",
            "--s3-only",
            "--direct",
            "--model",
            MODEL,
            "--no-rules",
            "--no-follow",
            "--json",
        ],
    )
    .await;
    let line: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&o.stdout).trim()).unwrap();
    let run = line["runId"].as_str().unwrap().to_string();
    fake.mem.complete_run(&run, true);
    let o = ham(&root, &["watch", &run, "--no-download", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert!(
        downloaded(&root).is_empty(),
        "no zip: {:?}\n{}",
        downloaded(&root),
        said(&o)
    );
    // The control: the same watch without the option downloads the zip.
    let o = ham(&root, &["watch", &run, "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert!(
        !downloaded(&root).is_empty(),
        "TRIGGER PRESENT: a plain watch downloads the zip\n{}",
        said(&o)
    );
}
