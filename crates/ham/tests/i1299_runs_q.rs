//! Issue 1299, with the compiled `ham` against loopback stand-in stages: a script that writes a key on the first line of a prompt finds the run
//! by that key. `ham runs --json` gives a run the row's `title` (the prompt's first line) when the row has one, and leaves it out otherwise.
//! `ham runs --q <text>` sends the text as the list's `q` filter, to every backend when the client has several, and lists what the stages
//! answer. Each stand-in filters its rows with the service's own filter (`RunFilter::from_params` and `RunFilter::matches`) on the query it
//! received. A `ham runs` without `--q` sends no filter and prints the bytes of before. The AWS identity is a test-only access key in the
//! process environment; nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

use ham_core::run_index::{RunFilter, RunRow, percent_decode};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const OWNER: &str = "arn:aws:sts::1:assumed-role/A/b";
const R1: &str = "01K6A0000000000000000000Q1";
const R2: &str = "01K6A0000000000000000000Q2";
const S1: &str = "01K6A0000000000000000000Q3";
const KEY: &str = "dogfood-key-7f3a";

/// The request targets (path and query) a stand-in received for its run list, in order.
type Seen = Arc<Mutex<Vec<String>>>;

/// The query of `target` as the service reads it: each `name=value` pair, percent-decoded.
fn params(target: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some((_, q)) = target.split_once('?') {
        for kv in q.split('&').filter(|kv| !kv.is_empty()) {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            out.insert(k.to_string(), percent_decode(v).unwrap());
        }
    }
    out
}

/// What a stand-in answers to the run list `target`: the rows of `rows` that the query's filter passes, or the service's 400.
fn answer(rows: &[Value], target: &str) -> (&'static str, Value) {
    match RunFilter::from_params(&params(target)) {
        Ok(filter) => {
            let kept: Vec<Value> = rows
                .iter()
                .filter(|r| {
                    let row: RunRow = serde_json::from_value((*r).clone()).unwrap();
                    filter.matches(&row)
                })
                .cloned()
                .collect();
            ("200 OK", json!({ "runs": kept }))
        }
        Err(e) => (
            "400 Bad Request",
            json!({"code": "bad-request", "message": e.0}),
        ),
    }
}

/// A stand-in stage on 127.0.0.1 that answers `GET <prefix>/v1/runs` with [`answer`] and 404 for every other route; the targets of its
/// list reads are logged. Every answer carries the backend version header, as a stage's does.
async fn serve(rows: Vec<Value>) -> (u16, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let rows = rows.clone();
            let log = Arc::clone(&log);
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
                let target = words.next().unwrap_or_default().to_string();
                let route = target.split('?').next().unwrap_or_default().to_string();
                let (status, reply) = if method == "GET" && route.ends_with("/v1/runs") {
                    log.lock().unwrap().push(target.clone());
                    answer(&rows, &target)
                } else {
                    (
                        "404 Not Found",
                        json!({"code": "not-found", "message": "no such route"}),
                    )
                };
                let text = reply.to_string();
                let out = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nx-hamh-backend-version: 5.65\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                    text.len()
                );
                let _ = sock.write_all(out.as_bytes()).await;
            });
        }
    });
    (port, seen)
}

fn at(port: u16) -> String {
    format!("http://127.0.0.1:{port}/direct")
}

static NEXT_HOME: AtomicU64 = AtomicU64::new(0);

/// A new home folder whose `config.toml` is `config`; the name holds the process id and a counter, so no two tests share one.
fn home(label: &str, config: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let dir = loop {
        let n = NEXT_HOME.fetch_add(1, Ordering::SeqCst);
        let dir = base.join(format!("ham-i1299-{label}-{}-{n}", std::process::id()));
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

/// The config of one backend, in the top-level keys, as a user with one stage writes it.
fn one(endpoint: &str) -> String {
    format!("apiEndpoint = \"{endpoint}\"\nregion = \"us-east-1\"\n")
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
            .env("AWS_ACCESS_KEY_ID", "ASIA-test-i1299")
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

fn row(id: &str, created: &str, extra: Value) -> Value {
    let mut v = json!({"runId": id, "status": "complete", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": created, "ownerPrincipalArn": OWNER});
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    v
}

/// Three runs of one stage: the newest carries the key on the first line of its prompt, the next has a title without it, and the oldest
/// has no title at all (a run that predates the index).
fn rows() -> Vec<Value> {
    vec![
        row(
            R1,
            "2026-12-10T10:00:09Z",
            json!({"title": format!("{KEY}: fix the login redirect")}),
        ),
        row(
            R2,
            "2026-12-09T10:00:09Z",
            json!({"title": "Add a percent_change helper"}),
        ),
        row(S1, "2026-12-08T10:00:09Z", json!({})),
    ]
}

/// The run list reads a stand-in received, as the query each carried (empty for none).
fn queries(seen: &Seen) -> Vec<BTreeMap<String, String>> {
    seen.lock().unwrap().iter().map(|t| params(t)).collect()
}

/// Whether every read in `got` carried `q` with the text `want`, and there was at least one.
fn all_carry(got: &[BTreeMap<String, String>], want: &str) -> bool {
    !got.is_empty()
        && got
            .iter()
            .all(|q| q.get("q").map(String::as_str) == Some(want))
}

fn ids(v: &Value) -> Vec<String> {
    v["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["runId"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1299_a_row_of_runs_json_carries_the_prompt_title_when_the_row_has_one() {
    let (port, _) = serve(rows()).await;
    let h = home("title", &one(&at(port)));
    let j = ham(&h, &["runs", "--json", "--no-runway"]).await;
    assert_eq!(j.code, 0, "{}", said(&j));
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    let runs = v["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 3, "{v}");
    assert_eq!(
        runs[0]["title"],
        json!(format!("{KEY}: fix the login redirect")),
        "{v}"
    );
    assert_eq!(
        runs[1]["title"],
        json!("Add a percent_change helper"),
        "{v}"
    );
    assert!(
        runs[2].get("title").is_none(),
        "a row without a title has none: {v}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1299_q_sends_the_key_as_q_and_lists_the_matching_run() {
    let (port, seen) = serve(rows()).await;
    let h = home("q", &one(&at(port)));
    let j = ham(&h, &["runs", "--q", KEY, "--json"]).await;
    assert_eq!(j.code, 0, "{}", said(&j));
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    assert_eq!(ids(&v), [R1], "{v}");
    assert_eq!(
        v["runs"][0]["title"],
        json!(format!("{KEY}: fix the login redirect"))
    );
    let got = queries(&seen);
    assert!(all_carry(&got, KEY), "every list read carries q: {got:?}");

    // The text form sends the same filter and prints the line of `ham runs` for the run that matches, and nothing else on standard output.
    let before = seen.lock().unwrap().len();
    let t = ham(&h, &["runs", "--q", KEY]).await;
    assert_eq!(t.code, 0, "{}", said(&t));
    assert_eq!(
        t.out,
        format!("{R1}  complete (green)  s3-only  2026-12-10T10:00:09Z\n"),
        "{}",
        said(&t)
    );
    let after = queries(&seen);
    assert!(all_carry(&after[before..], KEY), "{after:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1299_another_key_lists_no_run() {
    let (port, seen) = serve(rows()).await;
    let h = home("other", &one(&at(port)));
    let other = "dogfood-key-0000";
    let j = ham(&h, &["runs", "--q", other, "--json"]).await;
    assert_eq!(j.code, 0, "{}", said(&j));
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    assert_eq!(ids(&v), Vec::<String>::new(), "{v}");
    let t = ham(&h, &["runs", "--q", other]).await;
    assert_eq!(t.code, 0, "{}", said(&t));
    assert_eq!(t.out, "", "{}", said(&t));
    let got = queries(&seen);
    assert!(all_carry(&got, other), "{got:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1299_with_two_backends_each_receives_q_and_both_matches_are_listed() {
    const P1: &str = "01K6A0000000000000000000P1";
    let (work, work_seen) = serve(rows()).await;
    let (spare, spare_seen) = serve(vec![
        row(
            P1,
            "2026-12-11T10:00:09Z",
            json!({"title": format!("{KEY}: the second try")}),
        ),
        row(
            "01K6A0000000000000000000P2",
            "2026-12-07T10:00:09Z",
            json!({"title": "Unrelated work"}),
        ),
    ])
    .await;
    let h = home(
        "two",
        &tables(&[("work", &at(work)), ("spare", &at(spare))]),
    );
    let j = ham(&h, &["runs", "--q", KEY, "--json"]).await;
    assert_eq!(j.code, 0, "{}", said(&j));
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    assert_eq!(ids(&v), [P1, R1], "{v}");
    assert_eq!(v["runs"][0]["backend"], "spare", "{v}");
    assert_eq!(v["runs"][1]["backend"], "work", "{v}");
    for (alias, seen) in [("work", &work_seen), ("spare", &spare_seen)] {
        let got = queries(seen);
        assert!(all_carry(&got, KEY), "{alias}: {got:?}");
    }
    // The text form names the backend of each line, as `ham runs` does with two backends.
    let t = ham(&h, &["runs", "--q", KEY]).await;
    assert_eq!(t.code, 0, "{}", said(&t));
    let lines: Vec<&str> = t.out.lines().collect();
    assert_eq!(lines.len(), 2, "{}", said(&t));
    assert!(
        lines[0].starts_with(&format!("{P1}  spare  ")),
        "{}",
        said(&t)
    );
    assert!(
        lines[1].starts_with(&format!("{R1}  work  ")),
        "{}",
        said(&t)
    );
}

/// Review of issue 1299: what `help` and the user guide say of `--q`, the rows come "from every backend unless --backend names one":
/// with `--backend spare` only that stage receives the filtered read, and only its matching run is listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1299_backend_scopes_q_to_the_named_backend() {
    const P1: &str = "01K6A0000000000000000000P1";
    let (work, work_seen) = serve(rows()).await;
    let (spare, spare_seen) = serve(vec![row(
        P1,
        "2026-12-11T10:00:09Z",
        json!({"title": format!("{KEY}: the second try")}),
    )])
    .await;
    let h = home(
        "scoped",
        &tables(&[("work", &at(work)), ("spare", &at(spare))]),
    );
    let j = ham(&h, &["--backend", "spare", "runs", "--q", KEY, "--json"]).await;
    assert_eq!(j.code, 0, "{}", said(&j));
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    assert_eq!(ids(&v), [P1], "{v}");
    assert!(
        all_carry(&queries(&spare_seen), KEY),
        "{:?}",
        queries(&spare_seen)
    );
    assert_eq!(
        queries(&work_seen),
        Vec::<BTreeMap<String, String>>::new(),
        "the backend --backend does not name is not read"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1299_help_of_runs_lists_q() {
    let h = home("help", "");
    let r = ham(&h, &["help", "runs"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    assert!(r.out.contains("--q <text>"), "{}", said(&r));
}

/// Guard, green on the base too: `ham runs` without `--q` sends no filter and prints the bytes of before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1299_runs_without_q_sends_no_filter_and_keeps_its_bytes() {
    let (port, seen) = serve(rows()).await;
    let h = home("guard", &one(&at(port)));
    let t = ham(&h, &["runs", "--no-runway"]).await;
    assert_eq!(t.code, 0, "{}", said(&t));
    assert_eq!(
        t.out,
        format!(
            "{R1}  complete (green)  s3-only  2026-12-10T10:00:09Z\n{R2}  complete (green)  s3-only  2026-12-09T10:00:09Z\n{S1}  complete (green)  s3-only  2026-12-08T10:00:09Z\n"
        ),
        "{}",
        said(&t)
    );
    assert_eq!(t.err, "", "{}", said(&t));
    let got = seen.lock().unwrap().clone();
    assert!(
        !got.is_empty() && got.iter().all(|p| p == "/direct/v1/runs"),
        "{got:?}"
    );
}

/// An address that refuses every connection for as long as the test process lives: the port is bound, never listens and is never given back.
fn closed() -> String {
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();
    drop(held);
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket
        .bind(std::net::SocketAddr::from(([127, 0, 0, 1], port)))
        .unwrap();
    std::mem::forget(socket);
    at(port)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1299_a_backend_that_does_not_answer_is_named_and_the_others_are_listed() {
    let (work, _) = serve(rows()).await;
    let down = closed();
    let h = home("down", &tables(&[("work", &at(work)), ("lab", &down)]));
    let t = ham(&h, &["runs", "--q", KEY]).await;
    assert_eq!(t.code, 0, "{}", said(&t));
    let lines: Vec<&str> = t.out.lines().collect();
    assert_eq!(lines.len(), 1, "{}", said(&t));
    assert!(
        lines[0].starts_with(&format!("{R1}  work  ")),
        "{}",
        said(&t)
    );
    assert!(
        t.err.lines().any(|l| l.starts_with("lab: ")),
        "the backend that did not answer is named: {}",
        said(&t)
    );
    // With no backend that answers, the read fails.
    let (a, b) = (closed(), closed());
    let none = home("none", &tables(&[("work", &a), ("lab", &b)]));
    let n = ham(&none, &["runs", "--q", KEY]).await;
    assert_eq!(n.code, 1, "{}", said(&n));
    assert_eq!(n.out, "", "{}", said(&n));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1299_probe_runs_are_left_out_unless_probes_is_given() {
    let probe = row(
        "01K6A0000000000000000000Q9",
        "2026-12-11T10:00:09Z",
        json!({"title": format!("{KEY}: a probe"), "kind": "probe"}),
    );
    let mut all = rows();
    all.insert(0, probe);
    let (port, _) = serve(all).await;
    let h = home("probe", &one(&at(port)));
    let t = ham(&h, &["runs", "--q", KEY]).await;
    assert_eq!(t.code, 0, "{}", said(&t));
    assert_eq!(t.out.lines().count(), 1, "{}", said(&t));
    assert!(
        t.err
            .contains("1 probe run hidden; ham runs --probes shows it"),
        "{}",
        said(&t)
    );
    let p = ham(&h, &["runs", "--q", KEY, "--probes", "--json"]).await;
    assert_eq!(p.code, 0, "{}", said(&p));
    let v: Value = serde_json::from_str(p.out.trim()).unwrap();
    assert_eq!(ids(&v), ["01K6A0000000000000000000Q9", R1], "{v}");
}

/// One stage reached under two aliases (two path prefixes of one stand-in) lists its matching run once, naming both aliases, as `ham runs`
/// does (issue 1302).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1299_one_stage_under_two_aliases_lists_the_run_once_with_both_aliases() {
    let (port, seen) = serve(rows()).await;
    let also = format!("http://127.0.0.1:{port}/also");
    let h = home("aliases", &tables(&[("work", &at(port)), ("spare", &also)]));
    let t = ham(&h, &["runs", "--q", KEY]).await;
    assert_eq!(t.code, 0, "{}", said(&t));
    assert_eq!(
        t.out,
        format!("{R1}  work,spare  complete (green)  s3-only  2026-12-10T10:00:09Z\n"),
        "{}",
        said(&t)
    );
    assert!(all_carry(&queries(&seen), KEY), "{:?}", queries(&seen));
}
