//! Loopback stand-ins for two stages, for the tests of issues 1268, 1269 and 1273 that run the compiled `ham`. Each stage holds its own runs
//! and its own repository allowlist and answers as a stage does: `GET /v1/runs/<id>` is 200 for its own runs and 404 `no such run` for any
//! other; a start that continues or waits for a run it does not hold is 404 `no run <id> for this caller`; a `cc:` start whose name is not on
//! its allowlist is 422 `repo-not-allowed`, and so is a start with a `readRepos` repository not on it (issue 1357, `refused for --read: ...`). The check of a start gives the reason `allowlist` for such a name, the reason `allowlist-target` for a
//! `cc:` name that ends in `-elsewhere` (an entry that names another target) and the reason `repo-names` for a
//! `cc:` name outside `hamh-e2e-*` (the stage's rule of repository names). Every call is logged as `<METHOD> <route>`. The AWS identity is a test-only access key in the
//! process environment; nothing leaves 127.0.0.1.
#![allow(dead_code, clippy::unwrap_used)]

/// The stand-ins of `ham doctor` and `ham runs` for issues 1271 and 1272 (model lists, allowlist reads, the version header, an expired sign-in).
pub mod doctor;

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub type Log = Arc<Mutex<Vec<String>>>;

/// One stand-in stage: its `/direct` address and the log of what it was asked.
pub struct Stage {
    pub endpoint: String,
    pub log: Log,
}

impl Stage {
    /// Every call this stage got, in order.
    pub fn calls(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    /// The starts it got (`POST /direct/v1/direct/runs`, with or without a query).
    pub fn starts(&self) -> usize {
        self.calls()
            .iter()
            .filter(|c| *c == "POST /direct/v1/direct/runs")
            .count()
    }

    /// The checks of a start it got.
    pub fn checks(&self) -> usize {
        self.calls()
            .iter()
            .filter(|c| *c == "POST /direct/v1/direct/runs/check")
            .count()
    }

    /// The reads of its allowlist.
    pub fn repo_reads(&self) -> usize {
        self.calls()
            .iter()
            .filter(|c| *c == "GET /direct/v1/repos")
            .count()
    }

    /// The reads of one run.
    pub fn run_reads(&self, run_id: &str) -> usize {
        let want = format!("GET /direct/v1/runs/{run_id}");
        self.calls().iter().filter(|c| **c == want).count()
    }
}

/// What one stand-in holds.
pub struct Spec {
    /// The run ids this stage holds.
    pub runs: Vec<&'static str>,
    /// The `cc:` names on its allowlist (without the scheme).
    pub repos: Vec<&'static str>,
    /// The id of the run a start makes here.
    pub started: &'static str,
}

fn summary(id: &str) -> Value {
    json!({"runId": id, "status": "complete", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-09T17:00:00Z", "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b"})
}

fn cc_name(target: &Value) -> Option<String> {
    if target.get("mode").and_then(Value::as_str) != Some("repo") {
        return None;
    }
    let repo = target.get("repo")?.as_str()?;
    repo.strip_prefix("cc:").map(str::to_string)
}

pub async fn serve(spec: Spec) -> Stage {
    let listener = crate::support::reachable::reachable_tokio_listener();
    let port = listener.local_addr().unwrap().port();
    let log: Log = Arc::default();
    let seen = Arc::clone(&log);
    let spec = Arc::new(spec);
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = crate::support::accept::accept_retrying(|| listener.accept()).await;
            let (spec, seen) = (Arc::clone(&spec), Arc::clone(&seen));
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
                let body: Value = serde_json::from_slice(&buf[head_end..]).unwrap_or(Value::Null);
                let mut words = head.split_whitespace();
                let method = words.next().unwrap_or_default().to_string();
                let route = words
                    .next()
                    .unwrap_or_default()
                    .split('?')
                    .next()
                    .unwrap_or_default()
                    .to_string();
                seen.lock().unwrap().push(format!("{method} {route}"));
                let (status, reply) = answer(&spec, &method, &route, &body);
                let text = reply.to_string();
                let out = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nx-hamh-backend-version: 5.62\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                    text.len()
                );
                let _ = sock.write_all(out.as_bytes()).await;
            });
        }
    });
    Stage {
        endpoint: format!("http://127.0.0.1:{port}/direct"),
        log,
    }
}

/// The first run a start body follows (`continueFrom.runId`, `startWhen.afterRun`) that this stage does not hold.
fn not_held(spec: &Spec, body: &Value) -> Option<String> {
    [
        body.pointer("/continueFrom/runId"),
        body.pointer("/startWhen/afterRun"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .find(|id| !spec.runs.contains(id))
    .map(str::to_string)
}

/// The stage's sentence for a `cc:` target that is not on its allowlist.
fn refused_repo(spec: &Spec, body: &Value) -> Option<String> {
    let name = cc_name(body.get("target")?)?;
    (!spec.repos.contains(&name.as_str())).then(|| not_allowed(&name))
}

fn not_allowed(name: &str) -> String {
    format!(
        "cc:{name} is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:{name}`"
    )
}

/// Issue 1357: the `cc:` repositories of `readRepos` that are not on the allowlist, each with the stage's sentence, in the request's order.
fn refused_reads(spec: &Spec, body: &Value) -> Vec<String> {
    body.get("readRepos")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|r| r.get("repo")?.as_str()?.strip_prefix("cc:"))
        .filter(|n| !spec.repos.contains(n))
        .map(not_allowed)
        .collect()
}

fn answer(spec: &Spec, method: &str, route: &str, body: &Value) -> (&'static str, Value) {
    let no_route = (
        "404 Not Found",
        json!({"code": "not-found", "message": "no such route"}),
    );
    let no_run = |id: &str| {
        (
            "404 Not Found",
            json!({"code": "not-found", "message": format!("no run {id} for this caller")}),
        )
    };
    match (method, route) {
        ("GET", "/direct/v1/runs") => (
            "200 OK",
            json!({"runs": spec.runs.iter().map(|id| summary(id)).collect::<Vec<_>>()}),
        ),
        ("GET", "/direct/v1/whoami") => (
            "200 OK",
            json!({"principalArn": "arn:aws:sts::1:assumed-role/A/b", "account": "111111111111"}),
        ),
        ("GET", "/direct/v1/repos") => (
            "200 OK",
            json!({"repos": spec.repos.iter().map(|n| json!({"target": format!("cc:{n}"),
                "addedBy": "arn:aws:sts::1:assumed-role/A/b", "addedAt": "2026-12-01T00:00:00Z"})).collect::<Vec<_>>()}),
        ),
        ("POST", "/direct/v1/direct/runs") => {
            if let Some(id) = not_held(spec, body) {
                return no_run(&id);
            }
            // Issue 1357: the target's sentence, then one reason for every refused read, as control-api answers.
            let mut parts: Vec<String> = refused_repo(spec, body).into_iter().collect();
            let reads = refused_reads(spec, body);
            if !reads.is_empty() {
                parts.push(format!("refused for --read: {}", reads.join(" | ")));
            }
            if !parts.is_empty() {
                return (
                    "422 Unprocessable Entity",
                    json!({"code": "repo-not-allowed", "message": parts.join(" | ")}),
                );
            }
            ("200 OK", json!({"runId": spec.started, "status": "active"}))
        }
        ("POST", "/direct/v1/direct/runs/check") => {
            if let Some(id) = not_held(spec, body) {
                return no_run(&id);
            }
            let target = body
                .get("target")
                .cloned()
                .unwrap_or(json!({"mode": "s3-only"}));
            let mut reasons = Vec::new();
            if let Some(name) = body.get("target").and_then(cc_name)
                && !name.starts_with("hamh-e2e-")
            {
                reasons.push(json!({"rule": "repo-names",
                    "message": format!("refused: cc:{name} is outside the repository names of this stage (hamh-e2e-*); the stage owner changes the rule")}));
            }
            if let Some(name) = body.get("target").and_then(cc_name)
                && name.ends_with("-elsewhere")
            {
                reasons.push(json!({"rule": "allowlist-target",
                    "message": format!("refused: the allowlist entry of cc:{name} names another target")}));
            } else if let Some(why) = refused_repo(spec, body) {
                reasons.push(json!({"rule": "allowlist", "message": format!("refused: {why}")}));
            }
            for why in refused_reads(spec, body) {
                reasons.push(
                    json!({"rule": "allowlist", "message": format!("refused for --read: {why}")}),
                );
            }
            (
                "200 OK",
                json!({"target": target, "admissible": reasons.is_empty(), "reasons": reasons}),
            )
        }
        ("GET", r) => match r.strip_prefix("/direct/v1/runs/") {
            Some(id) if !id.contains('/') && spec.runs.contains(&id) => (
                "200 OK",
                json!({"summary": summary(id), "tokensUsed": 0, "costUsd": 0.0}),
            ),
            Some(id) if !id.contains('/') => (
                "404 Not Found",
                json!({"code": "not-found", "message": "no such run"}),
            ),
            _ => no_route,
        },
        _ => no_route,
    }
}

/// An address that refuses every connection for as long as the test process lives (the bound socket never listens and is never given back).
pub async fn closed_port() -> String {
    let held = tokio::net::TcpSocket::new_v4().unwrap();
    held.bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap();
    let port = held.local_addr().unwrap().port();
    std::mem::forget(held);
    format!("http://127.0.0.1:{port}/direct")
}

static NEXT_HOME: AtomicU64 = AtomicU64::new(0);

/// A fresh home folder whose `config.toml` is `config`.
pub fn home(label: &str, config: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let dir = loop {
        let n = NEXT_HOME.fetch_add(1, Ordering::SeqCst);
        let dir = base.join(format!("ham-stages-{label}-{}-{n}", std::process::id()));
        let made = std::fs::create_dir(&dir);
        if made
            .as_ref()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists)
        {
            continue;
        }
        made.unwrap();
        break dir;
    };
    let cfg = dir.join(".config/ham");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("config.toml"), config).unwrap();
    std::fs::write(dir.join("aws-config"), "").unwrap();
    std::fs::write(dir.join("aws-credentials"), "").unwrap();
    dir
}

/// The config of backends `work` and `spare` (in that order) at the two addresses, with `work` as `default_backend`.
pub fn two(work: &str, spare: &str) -> String {
    format!(
        "region = \"us-east-1\"\nconfigVersion = 1\ndefaultBackend = \"work\"\n\n[[backend]]\nalias = \"work\"\napiEndpoint = \"{work}\"\nregion = \"us-east-1\"\n\n[[backend]]\nalias = \"spare\"\napiEndpoint = \"{spare}\"\nregion = \"us-east-1\"\n"
    )
}

/// The config of one backend at `endpoint`.
pub fn one(endpoint: &str) -> String {
    format!("apiEndpoint = \"{endpoint}\"\nregion = \"us-east-1\"\n")
}

pub struct Ran {
    pub code: i32,
    pub out: String,
    pub err: String,
}

/// The compiled `ham` with `args`, a new process for each call (so no run map is left from an earlier call).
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
        let o = cmd.output().unwrap();
        Ran {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    })
    .await
    .unwrap()
}
