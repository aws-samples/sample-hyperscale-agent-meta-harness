//! `ham models --server` labels the engine of each row. The list a stage serves holds the rows of Cline and of OpenCode; the same
//! short name and the same model id appear once for each engine, with each engine's own context window. The table names the engine of each row,
//! and the `*` of the next run stands on one row, the one of the engine the next run uses.
//!
//! The stage here is the local `/v1` API, which serves this build's own list of both engines.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Output, Stdio};
use support::{AKID, Fake, REGION, SECRET, TOKEN};

const SONNET: &str = "global.anthropic.claude-sonnet-5-5";

/// A temp HOME with `~/.config/ham/config.toml` naming the fake (and `extra`), and a `credential_process` profile that prints the test stand-ins.
fn home(fake: &Fake, label: &str, extra: &str) -> PathBuf {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join(".config/ham")).unwrap();
    std::fs::write(
        root.join(".config/ham/config.toml"),
        format!(
            "apiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\n{extra}",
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

async fn ham(root: &PathBuf, args: &[&str]) -> Output {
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
        .stdin(Stdio::null());
    cmd.output().await.unwrap()
}

/// The rows of the table: the lines between the header and the first blank line.
fn rows(text: &str) -> Vec<&str> {
    text.lines().skip(1).take_while(|l| !l.is_empty()).collect()
}

async fn table(extra: &str, label: &str) -> String {
    let fake = Fake::start_with(true).await;
    let root = home(&fake, label, extra);
    let o = ham(&root, &["models", "--server"]).await;
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        fake.mem
            .seen()
            .iter()
            .any(|s| s.method == "GET" && s.path == "/v1/direct/models"),
        "the client asked the stage for its list"
    );
    text
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i892_models_server_names_the_engine_of_every_row() {
    let text = table("", "i892-server-engines").await;
    let rows = rows(&text);
    let sonnet: Vec<&&str> = rows.iter().filter(|l| l.contains(SONNET)).collect();
    assert_eq!(sonnet.len(), 2, "one sonnet row for each engine:\n{text}");
    assert!(
        sonnet[0][2..].starts_with("Cline") && sonnet[1][2..].starts_with("OpenCode"),
        "each row names its engine:\n{text}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i892_the_next_run_is_marked_on_one_row_of_the_runs_engine() {
    for (extra, engine) in [
        ("", "Cline"),
        ("default_engine = \"opencode\"\n", "OpenCode"),
    ] {
        let text = table(extra, &format!("i892-server-mark-{engine}")).await;
        let marked: Vec<&str> = rows(&text)
            .into_iter()
            .filter(|l| l.starts_with('*'))
            .collect();
        assert_eq!(
            marked.len(),
            1,
            "one row carries the mark of the next run:\n{text}"
        );
        assert!(
            marked[0][2..].starts_with(engine) && marked[0].contains(SONNET),
            "the mark is on the {engine} row of the next run's model:\n{text}"
        );
        assert_eq!(text.matches("next run (").count(), 1, "{text}");
    }
}
