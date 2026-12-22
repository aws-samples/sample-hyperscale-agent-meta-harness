//! Issue 1302: one stage reached under two aliases (two `[[backend]]` tables with two addresses of one stage), with the compiled `ham`
//! against loopback stand-in stages. `ham runs` lists each run of such a stage once and names both aliases (`work,spare` in the second field
//! of a line; `backend`, the first alias, and `aliases` in `--json`), and a command about such a run reaches the stage through the first
//! alias. Two stages that hold different runs list as before, and a run id that two different stages hold stays ambiguous. A client with one
//! backend prints the bytes of before. The AWS identity is a test-only access key in the process environment; nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const OWNER: &str = "arn:aws:sts::1:assumed-role/A/b";

type Log = Arc<Mutex<Vec<String>>>;

/// A stand-in stage on 127.0.0.1 that answers whatever the path prefix, so two prefixes of one port are two addresses of one stage:
/// `GET <prefix>/v1/runs` (its rows), `GET <prefix>/v1/runs/<id>` and `POST <prefix>/v1/runs/<id>/cancel` for a run it holds, 404 for the
/// rest. Every request is logged as `<METHOD> <path without query>`. Every answer carries the backend version header, as a stage's does.
struct Stage {
    port: u16,
    log: Log,
}

/// The status line and body the stand-in answers to `method` on `path` when it holds `rows`.
fn answer(rows: &[Value], method: &str, path: &str) -> (&'static str, Value) {
    let held = |id: &str| rows.iter().find(|r| r["runId"] == id).cloned();
    let tail = path.split_once("/v1/").map_or("", |(_, t)| t);
    let parts: Vec<&str> = tail.split('/').collect();
    let missing = || {
        (
            "404 Not Found",
            json!({"code": "not-found", "message": "no such run"}),
        )
    };
    match (method, parts.as_slice()) {
        ("GET", ["runs"]) => ("200 OK", json!({ "runs": rows })),
        ("GET", ["runs", id]) => match held(id) {
            Some(row) => (
                "200 OK",
                json!({"summary": row, "tokensUsed": 0, "costUsd": 0.0}),
            ),
            None => missing(),
        },
        ("POST", ["runs", id, "cancel"]) if held(id).is_some() => {
            ("200 OK", json!({"runId": id, "status": "active"}))
        }
        _ => missing(),
    }
}

async fn serve(rows: Vec<Value>) -> Stage {
    let listener = crate::support::reachable::reachable_tokio_listener();
    let port = listener.local_addr().unwrap().port();
    let log: Log = Arc::default();
    let seen = Arc::clone(&log);
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = crate::support::accept::accept_retrying(|| listener.accept()).await;
            let (rows, seen) = (rows.clone(), Arc::clone(&seen));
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
                let mut words = head.split_whitespace();
                let method = words.next().unwrap_or_default().to_string();
                let path = words
                    .next()
                    .unwrap_or_default()
                    .split('?')
                    .next()
                    .unwrap_or_default()
                    .to_string();
                seen.lock().unwrap().push(format!("{method} {path}"));
                let (status, reply) = answer(&rows, &method, &path);
                let text = reply.to_string();
                let out = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nx-hamh-backend-version: 5.64\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                    text.len()
                );
                let _ = sock.write_all(out.as_bytes()).await;
            });
        }
    });
    Stage { port, log }
}

impl Stage {
    fn at(&self) -> String {
        format!("http://127.0.0.1:{}/direct", self.port)
    }

    /// The same stage under another address: another path prefix on the same port, which the stand-in answers alike.
    fn again(&self) -> String {
        format!("http://127.0.0.1:{}/also", self.port)
    }

    fn calls(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn posts(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|c| c.starts_with("POST "))
            .collect()
    }
}

static NEXT_HOME: AtomicU64 = AtomicU64::new(0);

/// A new home folder whose `config.toml` is `config`; the name holds the process id and a counter, so no two tests share one.
fn home(label: &str, config: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let dir = loop {
        let n = NEXT_HOME.fetch_add(1, Ordering::SeqCst);
        let dir = base.join(format!("ham-i1302-{label}-{}-{n}", std::process::id()));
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

/// A config of the backends `(alias, address)`, in that order, as `[[backend]]` tables.
fn tables(backends: &[(&str, &str)]) -> String {
    let mut c = String::from("region = \"us-east-1\"\nconfigVersion = 1\n");
    for (alias, endpoint) in backends {
        c.push_str(&format!(
            "\n[[backend]]\nalias = \"{alias}\"\napiEndpoint = \"{endpoint}\"\nregion = \"us-east-1\"\n"
        ));
    }
    c
}

struct Ran {
    code: i32,
    out: String,
    err: String,
}

/// The compiled `ham` with `args`, a new process for each call.
async fn ham(home: &Path, args: &[&str]) -> Ran {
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
            .env("AWS_ACCESS_KEY_ID", "ASIA-test-i1302")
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

fn said(r: &Ran) -> String {
    format!("exit {}\nstdout:\n{}\nstderr:\n{}", r.code, r.out, r.err)
}

fn row(id: &str, at: &str) -> Value {
    json!({"runId": id, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": at, "ownerPrincipalArn": OWNER})
}

const S7: &str = "01K6A0000000000000000000S7";
const S2: &str = "01K6A0000000000000000000S2";
const W5: &str = "01K6A0000000000000000000W5";

/// The runs of the stage that `work` and `spare` both reach.
fn shared_rows() -> Vec<Value> {
    vec![
        row(S7, "2026-11-04T10:00:09Z"),
        row(S2, "2026-11-04T09:00:00Z"),
    ]
}

/// The runs of the stage of `other`.
fn other_rows() -> Vec<Value> {
    vec![row(W5, "2026-11-04T09:30:00Z")]
}

/// Two aliases of one stage beside a third stage: the config `work`, `spare` (the same stage under another address), `other`.
async fn three() -> (Stage, Stage, PathBuf) {
    let shared = serve(shared_rows()).await;
    let other = serve(other_rows()).await;
    let h = home(
        "aliases",
        &tables(&[
            ("work", &shared.at()),
            ("spare", &shared.again()),
            ("other", &other.at()),
        ]),
    );
    (shared, other, h)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1302_two_aliases_of_one_stage_list_each_run_once_naming_both_aliases() {
    let (_shared, _other, h) = three().await;
    let r = ham(&h, &["runs", "--no-runway"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    assert_eq!(
        r.out,
        format!(
            "{S7}  work,spare  active (green)  s3-only  2026-11-04T10:00:09Z\n\
             {W5}  other  active (green)  s3-only  2026-11-04T09:30:00Z\n\
             {S2}  work,spare  active (green)  s3-only  2026-11-04T09:00:00Z\n"
        ),
        "{}",
        said(&r)
    );

    let j = ham(&h, &["runs", "--json", "--no-runway"]).await;
    assert_eq!(j.code, 0, "{}", said(&j));
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    let runs = v["runs"].as_array().unwrap();
    let ids: Vec<&str> = runs.iter().map(|r| r["runId"].as_str().unwrap()).collect();
    assert_eq!(ids, [S7, W5, S2], "{v}");
    for r in [&runs[0], &runs[2]] {
        assert_eq!(r["backend"], "work", "{v}");
        assert_eq!(r["aliases"], json!(["work", "spare"]), "{v}");
    }
    assert_eq!(runs[1]["backend"], "other", "{v}");
    assert!(runs[1].get("aliases").is_none(), "{v}");
}

/// A command about a run of the stage that two aliases reach goes to that stage, through the first alias in config order. The base
/// refuses it (`run <id> is found in more than one backend (work, spare); ...`) and sends nothing that changes the run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1302_a_cancel_of_a_run_of_two_aliases_reaches_the_stage_through_the_first_alias() {
    let (shared, other, h) = three().await;
    let r = ham(&h, &["cancel", S7]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    assert_eq!(r.out, format!("run {S7} active\n"), "{}", said(&r));
    assert_eq!(
        shared.posts(),
        [format!("POST /direct/v1/runs/{S7}/cancel")],
        "{:?}",
        shared.calls()
    );
    assert!(other.posts().is_empty(), "{:?}", other.calls());
}

/// Guard, green on the base too: two stages that hold different runs list as before, each run with its own backend and no `aliases`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1302_two_stages_with_different_runs_list_as_before() {
    let work = serve(shared_rows()).await;
    let other = serve(other_rows()).await;
    let h = home(
        "two-stages",
        &tables(&[("work", &work.at()), ("other", &other.at())]),
    );
    let r = ham(&h, &["runs", "--no-runway"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    assert_eq!(
        r.out,
        format!(
            "{S7}  work  active (green)  s3-only  2026-11-04T10:00:09Z\n\
             {W5}  other  active (green)  s3-only  2026-11-04T09:30:00Z\n\
             {S2}  work  active (green)  s3-only  2026-11-04T09:00:00Z\n"
        ),
        "{}",
        said(&r)
    );
    let j = ham(&h, &["runs", "--json", "--no-runway"]).await;
    assert_eq!(j.code, 0, "{}", said(&j));
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    let runs = v["runs"].as_array().unwrap();
    let backends: Vec<&str> = runs
        .iter()
        .map(|r| r["backend"].as_str().unwrap())
        .collect();
    assert_eq!(backends, ["work", "other", "work"], "{v}");
    assert!(runs.iter().all(|r| r.get("aliases").is_none()), "{v}");
}

/// Guard, green on the base too: a stage that holds no run of the other alias (here none at all) lists as before, and the runs of the
/// other stage name only their own backend.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1302_a_stage_that_holds_no_run_of_the_other_lists_as_before() {
    let work = serve(shared_rows()).await;
    let empty = serve(Vec::new()).await;
    let h = home(
        "one-empty",
        &tables(&[("work", &work.at()), ("lab", &empty.at())]),
    );
    let r = ham(&h, &["runs", "--no-runway"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    assert_eq!(
        r.out,
        format!(
            "{S7}  work  active (green)  s3-only  2026-11-04T10:00:09Z\n\
             {S2}  work  active (green)  s3-only  2026-11-04T09:00:00Z\n"
        ),
        "{}",
        said(&r)
    );
}

/// Guard, green on the base too: a run id that two different stages hold (each also holds a run the other does not) stays ambiguous: it
/// is listed for each with backend `?`, and a cancel of it is refused before anything that changes a run is sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1302_a_run_id_that_two_different_stages_hold_stays_ambiguous() {
    let work = serve(shared_rows()).await;
    let lab = serve(vec![
        row(S7, "2026-11-04T10:00:09Z"),
        row(W5, "2026-11-04T09:30:00Z"),
    ])
    .await;
    let h = home(
        "two-stages-one-id",
        &tables(&[("work", &work.at()), ("lab", &lab.at())]),
    );
    let r = ham(&h, &["runs", "--no-runway"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    assert_eq!(
        r.out,
        format!(
            "{S7}  ?  active (green)  s3-only  2026-11-04T10:00:09Z\n\
             {S7}  ?  active (green)  s3-only  2026-11-04T10:00:09Z\n\
             {W5}  lab  active (green)  s3-only  2026-11-04T09:30:00Z\n\
             {S2}  work  active (green)  s3-only  2026-11-04T09:00:00Z\n"
        ),
        "{}",
        said(&r)
    );
    let c = ham(&h, &["cancel", S7]).await;
    assert_ne!(c.code, 0, "{}", said(&c));
    assert!(
        c.err.contains(&format!(
            "run {S7} is found in more than one backend (work, lab)"
        )),
        "{}",
        said(&c)
    );
    assert!(work.posts().is_empty() && lab.posts().is_empty());
}

/// Guard, green on the base too: with one backend `ham runs` and `ham runs --json` print the bytes of before: no backend field, no
/// `backend` or `aliases` member.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1302_one_backend_prints_the_runs_of_before() {
    let only = serve(shared_rows()).await;
    let h = home(
        "one",
        &format!("apiEndpoint = \"{}\"\nregion = \"us-east-1\"\n", only.at()),
    );
    let r = ham(&h, &["runs", "--no-runway"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    assert_eq!(
        r.out,
        format!(
            "{S7}  active (green)  s3-only  2026-11-04T10:00:09Z\n\
             {S2}  active (green)  s3-only  2026-11-04T09:00:00Z\n"
        )
    );
    assert_eq!(r.err, "");
    let j = ham(&h, &["runs", "--json", "--no-runway"]).await;
    assert_eq!(j.code, 0, "{}", said(&j));
    let expected = json!({"runs": [
        {"runId": S7, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
            "createdAt": "2026-11-04T10:00:09Z", "ownerPrincipalArn": OWNER},
        {"runId": S2, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
            "createdAt": "2026-11-04T09:00:00Z", "ownerPrincipalArn": OWNER},
    ]});
    // Issue 1485: the JSON output is compared as a parsed value, as member order is no part of its contract.
    crate::support::assert_same_json_doc(
        &j.out,
        &format!("{}\n", serde_json::to_string(&expected).unwrap()),
        "ham runs --json",
    );
}

/// `ham runs --ref <key>` over two aliases of one stage lists each run of the ticket once (oldest first, as with one backend) and names
/// both aliases, in text and in `--json`, as `ham runs` does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1302_runs_of_a_ticket_name_both_aliases_of_one_stage() {
    let ticket = json!({"externalRef": {"kind": "jira", "key": "PROJ-1"}});
    let with_ticket = |id: &str, at: &str| {
        let mut r = row(id, at);
        r["externalRef"] = ticket["externalRef"].clone();
        r
    };
    let shared = serve(vec![
        with_ticket(S7, "2026-11-04T10:00:09Z"),
        row(S2, "2026-11-04T09:00:00Z"),
    ])
    .await;
    let h = home(
        "ticket",
        &tables(&[("work", &shared.at()), ("spare", &shared.again())]),
    );
    let r = ham(&h, &["runs", "--ref", "jira:PROJ-1"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    assert_eq!(
        r.out,
        format!(
            "{S7}  work,spare  active (green)  s3-only  2026-11-04T10:00:09Z  ticket jira:PROJ-1\n"
        ),
        "{}",
        said(&r)
    );
    let j = ham(&h, &["runs", "--ref", "jira:PROJ-1", "--json"]).await;
    assert_eq!(j.code, 0, "{}", said(&j));
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    let runs = v["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{v}");
    assert_eq!(runs[0]["backend"], "work", "{v}");
    assert_eq!(runs[0]["aliases"], json!(["work", "spare"]), "{v}");
}
