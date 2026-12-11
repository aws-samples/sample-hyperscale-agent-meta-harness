//! Issue 1270 the older-stage sentence of `ham "<p>" --direct --check`. With several backends the sentence names the backend the check asked
//! and the version that backend reported, and its advice is `ham update`, which updates every backend; a client with one backend prints the
//! sentence it always printed. The stages are loopback stand-ins that answer the run list and the check (one of them as a stage of a release
//! before the check: 404 `not-found`, `no such route`). The AWS identity is a test-only access key in the process environment; nothing leaves
//! 127.0.0.1.
#![allow(clippy::unwrap_used)]

use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// The sentence a client with one backend prints for a stage without the check.
const ONE_BACKEND: &str = "ham: this stage predates the check of a start (it has no POST /v1/direct/runs/check): update it with ham update, or ask the person who runs the stage";

/// The request line of one call: the method and the route without its query.
fn request_line(head: &str) -> (String, String) {
    let mut words = head.split_whitespace();
    let method = words.next().unwrap_or_default().to_string();
    let route = words
        .next()
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default()
        .to_string();
    (method, route)
}

/// The answer of a stand-in stage. With `has_check` false it answers the check as a stage of a release before it.
fn answer(method: &str, route: &str, has_check: bool) -> (&'static str, serde_json::Value) {
    match (method, route) {
        ("GET", "/direct/v1/runs") => ("200 OK", json!({"runs": []})),
        ("GET", "/direct/v1/whoami") => (
            "200 OK",
            json!({"principalArn": "arn:aws:sts::1:assumed-role/A/b", "account": "111111111111"}),
        ),
        ("POST", "/direct/v1/direct/runs/check") if has_check => (
            "200 OK",
            json!({"admissible": true, "target": {"repo": "cc:hamh-e2e-demo"}, "reasons": []}),
        ),
        _ => (
            "404 Not Found",
            json!({"code": "not-found", "message": "no such route"}),
        ),
    }
}

/// A stand-in stage at `version` on a loopback port: its `/direct` address.
async fn serve(version: &'static str, has_check: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let head_end = loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let want: usize = head
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse().unwrap_or(0))
                    })
                    .unwrap_or(0);
                while buf.len() < head_end + want {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let (method, route) = request_line(&head);
                let (status, reply) = answer(&method, &route, has_check);
                let text = reply.to_string();
                let out = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nx-hamh-backend-version: {version}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                    text.len()
                );
                let _ = sock.write_all(out.as_bytes()).await;
            });
        }
    });
    format!("http://127.0.0.1:{port}/direct")
}

/// A new home folder with `config` as its config file.
fn home(label: &str, config: &str) -> PathBuf {
    let dir = crate::support::scratch(&format!("i1270-check-{label}"));
    std::fs::create_dir_all(dir.join(".config/ham")).unwrap();
    std::fs::write(dir.join(".config/ham/config.toml"), config).unwrap();
    std::fs::write(dir.join("aws-config"), "").unwrap();
    std::fs::write(dir.join("aws-credentials"), "").unwrap();
    dir
}

async fn ham(home: &Path, args: &[&str]) -> (i32, String, String) {
    let home = home.to_path_buf();
    let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    tokio::task::spawn_blocking(move || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ham"));
        cmd.args(&args).env_clear();
        for (k, v) in std::env::vars() {
            if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
                cmd.env(k, v);
            }
        }
        cmd.env("PATH", "/usr/bin:/bin")
            .env("HOME", &home)
            .env("AWS_ACCESS_KEY_ID", "ASIA-test-cli")
            .env("AWS_SECRET_ACCESS_KEY", "test-secret-not-a-key")
            .env("AWS_SESSION_TOKEN", "test-session-token")
            .env("AWS_EC2_METADATA_DISABLED", "true")
            .env("AWS_CONFIG_FILE", home.join("aws-config"))
            .env("AWS_SHARED_CREDENTIALS_FILE", home.join("aws-credentials"))
            .env("HAMH_NO_DEPRECATION_NOTICES", "1");
        let o = cmd.output().unwrap();
        (
            o.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&o.stdout).into_owned(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )
    })
    .await
    .unwrap()
}

fn check(extra: &[&'static str]) -> Vec<&'static str> {
    let mut a = vec![
        "Fix the flaky test",
        "--repo",
        "cc:hamh-e2e-demo",
        "--direct",
        "--model",
        "us.openai.gpt-6.1-sol",
        "--no-rules",
        "--check",
    ];
    a.extend_from_slice(extra);
    a
}

/// With two backends the sentence names the backend the check asked and the version it reported.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270_with_several_backends_the_older_stage_sentence_names_the_backend_and_its_version() {
    let work = serve("5.62", true).await;
    let spare = serve("5.54", false).await;
    let config = format!(
        "configVersion = 1\ndefaultBackend = \"work\"\n\n[[backend]]\nalias = \"work\"\napiEndpoint = \"{work}\"\nregion = \"us-east-1\"\n\n[[backend]]\nalias = \"spare\"\napiEndpoint = \"{spare}\"\nregion = \"us-east-1\"\n"
    );
    let h = home("many", &config);
    let (code, out, err) = ham(&h, &check(&["--backend", "spare"])).await;
    assert_eq!(code, 1, "{out}\n{err}");
    assert!(out.trim().is_empty(), "{out}");
    assert_eq!(
        err.trim_end(),
        "ham: backend spare is v5.54, which predates the check of a start (it has no POST /v1/direct/runs/check): update it with ham update, which updates every backend, or ask the person who runs that stage",
        "{err}"
    );
}

/// Guard (green before issue 1270 too): with one backend the sentence is the one it always was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270_with_one_backend_the_older_stage_sentence_is_unchanged() {
    let only = serve("5.54", false).await;
    let h = home(
        "one",
        &format!("apiEndpoint = \"{only}\"\nregion = \"us-east-1\"\n"),
    );
    let (code, out, err) = ham(&h, &check(&[])).await;
    assert_eq!(code, 1, "{out}\n{err}");
    assert_eq!(err.trim_end(), ONE_BACKEND, "{err}");
}

/// Review of issue 1270: a backend whose answers carry no version this client can read gets a plain sentence: it reports no version and may
/// predate the check.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270fix_the_older_stage_sentence_without_a_known_version_reads_plainly() {
    let work = serve("5.62", true).await;
    let spare = serve("not-a-version", false).await;
    let config = format!(
        "configVersion = 1\ndefaultBackend = \"work\"\n\n[[backend]]\nalias = \"work\"\napiEndpoint = \"{work}\"\nregion = \"us-east-1\"\n\n[[backend]]\nalias = \"spare\"\napiEndpoint = \"{spare}\"\nregion = \"us-east-1\"\n"
    );
    let h = home("unknown", &config);
    let (code, out, err) = ham(&h, &check(&["--backend", "spare"])).await;
    assert_eq!(code, 1, "{out}\n{err}");
    assert_eq!(
        err.trim_end(),
        "ham: backend spare reports no version and may predate the check of a start (it has no POST /v1/direct/runs/check): update it with ham update, which updates every backend, or ask the person who runs that stage",
        "{err}"
    );
}
