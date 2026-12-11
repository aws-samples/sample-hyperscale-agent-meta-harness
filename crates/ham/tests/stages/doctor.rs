//! `stages::doctor`: loopback stand-ins for stages (issues 1271 and 1272): each answers the reads `ham doctor` and `ham runs` make, with the real service's
//! model lists (`control_api::direct_models`), the allowlist its test gives it and the version header on every answer. A stand-in can refuse
//! the allowlist read as the service does, or answer every call as a gateway answers an expired sign-in. The compiled `ham` runs in a clean
//! environment with a test-only access key; nothing leaves 127.0.0.1.
#![allow(dead_code, clippy::unwrap_used)]

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// The principal every stand-in reports.
pub const PRINCIPAL: &str = "arn:aws:sts::111111111111:assumed-role/Dev/me";

/// What one stand-in answers.
#[derive(Clone, Debug)]
pub struct Spec {
    /// The account of its whoami answer.
    pub account: &'static str,
    /// The targets of its allowlist; `None` refuses the read with the service's own 403.
    pub repos: Option<Vec<&'static str>>,
    /// The rows of its run list.
    pub runs: Vec<Value>,
    /// Every call is answered as a gateway answers an expired sign-in (403 without the version header).
    pub expired: bool,
}

impl Spec {
    pub fn healthy(account: &'static str, repos: &[&'static str]) -> Self {
        Self {
            account,
            repos: Some(repos.to_vec()),
            runs: Vec::new(),
            expired: false,
        }
    }
}

/// The version of this checkout (`VERSION` at the root): the stand-ins report it, so a healthy versions line passes.
pub fn version() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../VERSION"))
        .unwrap()
        .trim()
        .to_string()
}

/// One allowlist entry as the service writes it.
pub fn entry(target: &str) -> Value {
    json!({"target": target, "addedBy": PRINCIPAL, "addedAt": "2026-12-01T10:00:00Z"})
}

/// One run row of the list.
pub fn row(id: &str, at: &str) -> Value {
    json!({"runId": id, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": at, "ownerPrincipalArn": PRINCIPAL})
}

fn answer(spec: &Spec, method: &str, route: &str) -> (&'static str, Value) {
    match (method, route) {
        ("GET", "/direct/v1/whoami") => (
            "200 OK",
            json!({"principalArn": PRINCIPAL, "account": spec.account}),
        ),
        ("GET", "/direct/v1/models") => (
            "200 OK",
            serde_json::to_value(control_api::direct_models::models_response()).unwrap(),
        ),
        ("GET", "/direct/v1/direct/models") => (
            "200 OK",
            serde_json::to_value(control_api::direct_models::stage_list(None)).unwrap(),
        ),
        ("GET", "/direct/v1/repos") => match &spec.repos {
            Some(r) => (
                "200 OK",
                json!({"repos": r.iter().map(|t| entry(t)).collect::<Vec<_>>()}),
            ),
            None => (
                "403 Forbidden",
                json!({"code": "forbidden", "message": "the allowlist is not yours to read"}),
            ),
        },
        ("GET", "/direct/v1/runs") => ("200 OK", json!({"runs": spec.runs})),
        _ => (
            "404 Not Found",
            json!({"code": "not-found", "message": "no such route"}),
        ),
    }
}

/// Starts a stand-in on a free loopback port; its endpoint ends in `/direct`.
pub async fn serve(spec: Spec) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let version = version();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let (spec, version) = (spec.clone(), version.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let mut words = head.split_whitespace();
                let method = words.next().unwrap_or_default().to_string();
                let route = words
                    .next()
                    .unwrap_or_default()
                    .split('?')
                    .next()
                    .unwrap_or_default()
                    .to_string();
                let out = if spec.expired {
                    let text = json!({"message": "Signature expired: the security token included in the request is expired"}).to_string();
                    format!(
                        "HTTP/1.1 403 Forbidden\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                        text.len()
                    )
                } else {
                    let (status, reply) = answer(&spec, &method, &route);
                    let text = reply.to_string();
                    format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nx-hamh-backend-version: {version}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                        text.len()
                    )
                };
                let _ = sock.write_all(out.as_bytes()).await;
            });
        }
    });
    format!("http://127.0.0.1:{port}/direct")
}

/// An address that refuses every connection for as long as the test process lives: the port is bound, never listens and is never given back.
pub async fn closed_port() -> String {
    let held = tokio::net::TcpSocket::new_v4().unwrap();
    held.bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap();
    let port = held.local_addr().unwrap().port();
    std::mem::forget(held);
    format!("http://127.0.0.1:{port}/direct")
}

/// A stand-in that reads each request, records it as `<METHOD> <route>` and closes the connection without an answer: a failure of the
/// transport that the retry policy would ask again (a connection that drops before a whole answer arrives), so the record holds every attempt a
/// client made. Its endpoint ends in `/direct`.
pub async fn dropping() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let mut words = head.split_whitespace();
                let method = words.next().unwrap_or_default();
                let route = words
                    .next()
                    .unwrap_or_default()
                    .split('?')
                    .next()
                    .unwrap_or_default();
                log.lock().unwrap().push(format!("{method} {route}"));
            });
        }
    });
    (format!("http://127.0.0.1:{port}/direct"), seen)
}

static NEXT_HOME: AtomicU64 = AtomicU64::new(0);

/// A new home folder with `config` as its config file and AWS files of its own. The config file defines one profile, `other`, and no
/// credentials, so a backend that names any other profile names one these files do not define.
pub fn home(label: &str, config: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let dir = loop {
        let n = NEXT_HOME.fetch_add(1, Ordering::SeqCst);
        let dir = base.join(format!("ham-stages-{label}-{}-{n}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            made => {
                made.unwrap();
                break dir;
            }
        }
    };
    let cfg = dir.join(".config/ham");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("config.toml"), config).unwrap();
    std::fs::write(
        dir.join("aws-config"),
        "[profile other]\nregion = us-east-1\n",
    )
    .unwrap();
    std::fs::write(dir.join("aws-credentials"), "").unwrap();
    dir
}

/// A config file: the first backend is `default` (the top-level keys), then one `[[backend]]` table for each further one. Each backend is
/// `(alias, endpoint, profile)`, and every backend names the Region.
pub fn config(backends: &[(&str, &str, Option<&str>)]) -> String {
    let mut text = String::new();
    for (i, (alias, endpoint, profile)) in backends.iter().enumerate() {
        if i == 0 {
            text.push_str(&format!(
                "apiEndpoint = \"{endpoint}\"\nregion = \"us-east-1\"\nconfigVersion = 1\n"
            ));
        } else {
            text.push_str(&format!(
                "\n[[backend]]\nalias = \"{alias}\"\napiEndpoint = \"{endpoint}\"\nregion = \"us-east-1\"\n"
            ));
        }
        if let Some(p) = profile {
            text.push_str(&format!("awsProfile = \"{p}\"\n"));
        }
    }
    text
}
pub struct Ran {
    pub code: i32,
    pub out: String,
    pub err: String,
    pub took: Duration,
}

/// The compiled `ham` with `args` in a clean environment: the home folder, its AWS files and a test-only access key.
pub async fn ham(home: &Path, args: &[&str]) -> Ran {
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
            .env("AWS_ACCESS_KEY_ID", "ASIA-test-stages")
            .env("AWS_SECRET_ACCESS_KEY", "test-secret-not-a-key")
            .env("AWS_SESSION_TOKEN", "test-session-token")
            .env("AWS_EC2_METADATA_DISABLED", "true")
            .env("AWS_CONFIG_FILE", home.join("aws-config"))
            .env("AWS_SHARED_CREDENTIALS_FILE", home.join("aws-credentials"))
            .env("HAMH_NO_DEPRECATION_NOTICES", "1");
        let started = Instant::now();
        let o = cmd.output().unwrap();
        Ran {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
            took: started.elapsed(),
        }
    })
    .await
    .unwrap()
}

/// The check lines of a plain doctor report whose detail is led by `<alias>: `.
pub fn lines_of<'a>(out: &'a str, alias: &str) -> Vec<&'a str> {
    let lead = format!("{alias}: ");
    out.lines()
        .filter(|l| {
            l.splitn(3, ' ')
                .nth(2)
                .is_some_and(|d| d.starts_with(&lead))
        })
        .collect()
}

/// The indented entry lines right under the first line that starts with `line`, without their `added by` part.
pub fn entries_under(out: &str, line: &str) -> Vec<String> {
    let lines: Vec<&str> = out.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.starts_with(line))
        .unwrap_or_else(|| panic!("no line {line:?}:\n{out}"));
    lines[at + 1..]
        .iter()
        .take_while(|l| l.starts_with("  "))
        .map(|l| {
            l.trim()
                .split(" added by ")
                .next()
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}
