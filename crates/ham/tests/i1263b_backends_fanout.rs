//! Issues 1262, 1263 and 1264 over several backends, with the compiled `ham` against loopback stand-in stages. `ham decisions` reads every
//! backend at once and names the backend of each decision (` on <alias>` in a line, `backend` in `--json`); a backend that could not be read
//! gets one line on standard error and the others are still listed. The runway ask of `ham runs` is judged per backend and only for a backend
//! whose run list was read. One stage reached under two addresses (two aliases, told apart from two stages by the run ids both list) gets one
//! runway line and at most one ask, both naming the two aliases, and its runs are counted once. A client with one backend prints the bytes of
//! before. The AWS identity is a test-only access key in the process environment; nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

use ham::api::Api;
use ham::backends::{Backends, BoxBuild};
use ham::http::{ControlPlane, Response, TransportError};
use ham::output::Output;
use ham_core::backends::{BackendDef, Health};
use harness_protocol::common::rfc3339_of_unix;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const H: i64 = 3_600;
const OWNER: &str = "arn:aws:sts::1:assumed-role/A/b";

/// What one stand-in stage answers: its run list (`None`: the service refuses the read with a 400) and its open decisions (`null`: the
/// stage predates the route).
#[derive(Clone)]
struct Spec {
    runs: Option<Vec<Value>>,
    decisions: Value,
}

/// A stand-in stage on 127.0.0.1 that answers `GET <prefix>/v1/runs` and `GET <prefix>/v1/decisions` whatever the prefix, so two addresses
/// (two prefixes of one port) reach the same stage. Every answer carries the backend version header, as a stage's does.
async fn serve(spec: Spec) -> u16 {
    let listener = crate::support::reachable::reachable_tokio_listener();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = crate::support::accept::accept_retrying(|| listener.accept()).await;
            let spec = spec.clone();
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
                let (status, reply) = match (method.as_str(), route.as_str()) {
                    ("GET", r) if r.ends_with("/v1/runs") => match &spec.runs {
                        Some(rows) => ("200 OK", json!({ "runs": rows })),
                        None => (
                            "400 Bad Request",
                            json!({"code": "bad-request", "message": "this stand-in refuses the run list"}),
                        ),
                    },
                    // A stage that predates the list (decisions `null`) answers 404 `no such route` below.
                    ("GET", r) if r.ends_with("/v1/decisions") && !spec.decisions.is_null() => {
                        ("200 OK", spec.decisions.clone())
                    }
                    _ => (
                        "404 Not Found",
                        json!({"code": "not-found", "message": "no such route"}),
                    ),
                };
                let text = reply.to_string();
                let out = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nx-hamh-backend-version: 5.64\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                    text.len()
                );
                let _ = sock.write_all(out.as_bytes()).await;
            });
        }
    });
    port
}

fn at(port: u16) -> String {
    format!("http://127.0.0.1:{port}/direct")
}

/// The same stage under another address: another path prefix on the same port, which the stand-in answers alike.
fn again(port: u16) -> String {
    format!("http://127.0.0.1:{port}/also")
}

/// An address that refuses every connection for as long as the test process lives: the port is bound, never listens and is never given back.
async fn closed() -> String {
    let held = tokio::net::TcpSocket::new_v4().unwrap();
    held.bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap();
    let port = held.local_addr().unwrap().port();
    std::mem::forget(held);
    at(port)
}

static NEXT_HOME: AtomicU64 = AtomicU64::new(0);

/// A new home folder whose `config.toml` is `config`; the name holds the process id and a counter, so no two tests share one.
fn home(label: &str, config: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let dir = loop {
        let n = NEXT_HOME.fetch_add(1, Ordering::SeqCst);
        let dir = base.join(format!("ham-i1263b-{label}-{}-{n}", std::process::id()));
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

/// A config of the backends `(alias, address)`, in that order, as `[[backend]]` tables, then `extra` (a `[run]` table).
fn tables(backends: &[(&str, &str)], extra: &str) -> String {
    let mut c = String::from("region = \"us-east-1\"\nconfigVersion = 1\n");
    for (alias, endpoint) in backends {
        c.push_str(&format!(
            "\n[[backend]]\nalias = \"{alias}\"\napiEndpoint = \"{endpoint}\"\nregion = \"us-east-1\"\n"
        ));
    }
    c.push_str(extra);
    c
}

/// The config of one backend, in the top-level keys, as a user with one stage writes it.
fn one(endpoint: &str) -> String {
    format!("apiEndpoint = \"{endpoint}\"\nregion = \"us-east-1\"\n")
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
            .env("AWS_ACCESS_KEY_ID", "ASIA-test-i1263b")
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

fn now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

fn row(id: &str, status: &str, extra: Value) -> Value {
    let mut v = json!({"runId": id, "status": status, "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-11-04T10:00:09Z", "ownerPrincipalArn": OWNER});
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    v
}

fn decision(run: &str, status: &str, path: &str, question: &str, needed_by: &str) -> Value {
    json!({"runId": run, "runStatus": status, "path": path, "question": question,
        "options": ["a: one way", "b: the other way"], "pick": "a", "neededBy": needed_by,
        "withoutAnswer": "the run keeps a"})
}

const WORK_RUN: &str = "01K6A0000000000000000000W1";
const SPARE_RUN: &str = "01K6A0000000000000000000S1";

fn work_decisions() -> Value {
    json!({"decisions": [decision(WORK_RUN, "active", ".ham/decisions/market.md", "Which market first?", "2026-12-11T09:00Z")]})
}

fn spare_decisions() -> Value {
    json!({"decisions": [decision(SPARE_RUN, "complete", ".ham/decisions/account.md", "Which account pays?", "2026-12-10T12:00Z")]})
}

fn none() -> Value {
    json!({"decisions": []})
}

/// What `ham decisions` prints for the one decision of `work` with one backend: the bytes of before.
const WORK_BLOCK: &str = "run 01K6A0000000000000000000W1  .ham/decisions/market.md\n  Question: Which market first?\n  - a: one way\n  - b: the other way\n  Pick: a\n  Needed by: 2026-12-11T09:00Z\n  Without an answer: the run keeps a\n  Answer: ham say 01K6A0000000000000000000W1 '<your answer>'\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1263b_decisions_lists_every_backend_each_with_its_backend_and_names_the_one_not_read() {
    let work = serve(Spec {
        runs: Some(Vec::new()),
        decisions: work_decisions(),
    })
    .await;
    let spare = serve(Spec {
        runs: Some(Vec::new()),
        decisions: spare_decisions(),
    })
    .await;
    let lab = closed().await;
    let h = home(
        "decisions",
        &tables(
            &[("work", &at(work)), ("spare", &at(spare)), ("lab", &lab)],
            "",
        ),
    );
    let r = ham(&h, &["decisions"]).await;
    let work_at = r
        .out
        .find("run 01K6A0000000000000000000W1 on work  .ham/decisions/market.md\n");
    let spare_at = r
        .out
        .find("run 01K6A0000000000000000000S1 on spare  .ham/decisions/account.md\n");
    assert!(work_at.is_some() && spare_at.is_some(), "{}", said(&r));
    assert!(work_at < spare_at, "config order: {}", said(&r));
    // The others are listed, and the command keeps the exit code of a read that failed, 1, as it gives with one backend: a script never
    // takes a list with a backend missing for a whole one.
    assert_eq!(r.code, 1, "{}", said(&r));
    assert!(
        r.out
            .contains("  Answer: ham continue 01K6A0000000000000000000S1 '<your answer>'\n"),
        "{}",
        said(&r)
    );
    let named: Vec<&str> = r
        .err
        .lines()
        .filter(|l| l.starts_with("lab: its decisions could not be read: "))
        .collect();
    assert_eq!(named.len(), 1, "{}", said(&r));
    assert!(
        !r.err
            .lines()
            .any(|l| l.starts_with("work:") || l.starts_with("spare:")),
        "{}",
        said(&r)
    );

    let j = ham(&h, &["decisions", "--json"]).await;
    assert_eq!(j.code, 1, "{}", said(&j));
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    let list = v["decisions"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{v}");
    assert_eq!(
        (&list[0]["runId"], &list[0]["backend"]),
        (&json!(WORK_RUN), &json!("work")),
        "{v}"
    );
    assert_eq!(
        (&list[1]["runId"], &list[1]["backend"]),
        (&json!(SPARE_RUN), &json!("spare")),
        "{v}"
    );
    assert_eq!(v["unread"][0]["backend"], "lab", "{v}");
    assert_eq!(v["partial"], true, "{v}");

    // `--download` names the backend of each decision in the file.
    let file = h.join("open.md");
    let d = ham(&h, &["decisions", "--download", file.to_str().unwrap()]).await;
    assert_eq!(d.code, 1, "{}", said(&d));
    let md = std::fs::read_to_string(&file).unwrap();
    assert!(
        md.contains("- Backend: `work`\n") && md.contains("- Backend: `spare`\n"),
        "{md}"
    );

    // `--backend` reads that one backend and prints what one backend prints.
    let aimed = ham(&h, &["decisions", "--backend", "spare"]).await;
    assert_eq!(aimed.code, 0, "{}", said(&aimed));
    assert!(
        aimed
            .out
            .starts_with("run 01K6A0000000000000000000S1  .ham/decisions/account.md\n"),
        "{}",
        said(&aimed)
    );
    assert!(!aimed.out.contains("W1"), "{}", said(&aimed));
}

/// A stage whose list of decisions has as many pages as its alias says, each `page_s` seconds after its request.
struct Paged {
    pages: usize,
    page_s: u64,
}

impl ControlPlane for Paged {
    async fn call(
        &self,
        _method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        tokio::time::sleep(Duration::from_secs(self.page_s)).await;
        let n = path
            .split_once("nextToken=")
            .map_or(1, |(_, t)| t.parse().unwrap());
        let mut body = work_decisions();
        if n < self.pages {
            body["nextToken"] = json!((n + 1).to_string());
        }
        Ok(Response {
            status: 200,
            headers: std::collections::BTreeMap::new(),
            body: body.to_string().into_bytes(),
        })
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        unreachable!("a list of decisions fetches nothing")
    }
}

/// Issue 1536 over several backends: the 15 seconds of a backend are for one page of its list, so a long list ends; a page that takes longer
/// is still no answer. The clock is paused.
#[tokio::test(start_paused = true)]
async fn i1536_the_limit_of_a_backend_counts_for_one_page_of_its_decisions() {
    let factory = |d: BackendDef| -> BoxBuild<Paged> {
        Box::pin(async move {
            let (pages, page_s) = if d.alias == "long" { (4, 10) } else { (1, 16) };
            Ok(Paged { pages, page_s })
        })
    };
    let def = |alias: &str| BackendDef {
        alias: alias.into(),
        api_endpoint: None,
        region: None,
        aws_profile: None,
        customer_content: false,
    };
    let plane = Backends::connect(vec![def("long"), def("silent")], None, factory)
        .await
        .unwrap();
    let plane = Arc::new(plane);
    let out = Output::capture();
    let code = ham::decisions_cmd::run(&Api::new(plane.clone()), None, None, true, &out).await;
    let said = out.finish(code);
    let texts: Vec<&str> = said.chunks.iter().map(|c| c.text.as_str()).collect();
    let failed = "long: its decisions could not be read";
    assert!(!texts.iter().any(|t| t.starts_with(failed)), "{texts:?}");
    let answer: Value = serde_json::from_str(texts[0]).unwrap();
    let rows = answer["decisions"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "every page of `long`: {said:?}");
    assert_eq!(answer["unread"].as_array().unwrap().len(), 1, "{answer}");
    assert_eq!(answer["unread"][0]["backend"], "silent", "{answer}");
    let why = "silent: its decisions could not be read: no answer in 15 s\n";
    assert_eq!(texts[1..], [why], "the words of before");
    let view = plane.backend_view().unwrap();
    let health: Vec<&Health> = view.backends.iter().map(|b| &b.health).collect();
    assert_eq!(health, [&Health::Up, &Health::Slow]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1263b_decisions_with_no_backend_read_exits_1_and_names_each() {
    let (a, b) = (closed().await, closed().await);
    let h = home(
        "decisions-closed",
        &tables(&[("work", &a), ("spare", &b)], ""),
    );
    let r = ham(&h, &["decisions"]).await;
    assert_eq!(r.code, 1, "{}", said(&r));
    assert!(r.out.is_empty(), "{}", said(&r));
    for alias in ["work", "spare"] {
        assert!(
            r.err
                .lines()
                .any(|l| l.starts_with(&format!("{alias}: its decisions could not be read: "))),
            "{}",
            said(&r)
        );
    }
}

/// Issue 1542 over several backends: each backend's list follows its own runs, one line counts what every backend left out, and a backend
/// whose run list was not read is named, as its decisions cannot be judged; `--all` needs no run list.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1542_the_rest_is_counted_over_every_backend() {
    let old = json!({"lastActivity": rfc3339_of_unix(now() - 9 * 24 * H)});
    let mut stages = Vec::new();
    for (runs, decisions) in [
        (
            Some(vec![row(WORK_RUN, "active", json!({}))]),
            work_decisions(),
        ),
        (
            Some(vec![row(SPARE_RUN, "complete", old)]),
            spare_decisions(),
        ),
        (None, spare_decisions()),
    ] {
        stages.push(at(serve(Spec { runs, decisions }).await));
    }
    let backends = [
        ("work", stages[0].as_str()),
        ("spare", stages[1].as_str()),
        ("lab", stages[2].as_str()),
    ];
    let h = home("decisions-rest", &tables(&backends, ""));
    let r = ham(&h, &["decisions", "--json"]).await;
    let v: Value = serde_json::from_str(r.out.trim()).unwrap();
    assert_eq!(v["decisions"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["decisions"][0]["backend"], "work", "{v}");
    assert_eq!(v["notListed"], 1, "{v}");
    assert_eq!(v["unread"][0]["backend"], "lab", "{v}");
    let r = ham(&h, &["decisions", "--all"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    assert_eq!(r.out.matches("  Question: ").count(), 3, "{}", said(&r));
}

/// Guard, green on the base too: with one backend `ham decisions` prints the bytes of before, and `--json` the stage's answer unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1263b_one_backend_prints_the_decisions_of_before() {
    let only = serve(Spec {
        runs: Some(Vec::new()),
        decisions: work_decisions(),
    })
    .await;
    let h = home("decisions-one", &one(&at(only)));
    let r = ham(&h, &["decisions"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    assert_eq!(r.out, WORK_BLOCK, "{}", said(&r));
    assert_eq!(r.err, "", "{}", said(&r));
    let j = ham(&h, &["decisions", "--json"]).await;
    assert_eq!(j.code, 0, "{}", said(&j));
    let expected: harness_protocol::decisions::DecisionsResponse =
        serde_json::from_value(work_decisions()).unwrap();
    // Issue 1485: the JSON output is compared as a parsed value, as member order is no part of its contract.
    crate::support::assert_same_json_doc(
        &j.out,
        &format!("{}\n", serde_json::to_string(&expected).unwrap()),
        "ham decisions --json",
    );
}

/// A run held until six hours from `now` and no delivered run, so it is counted at the 24 h limit of a run: a runway of about 30.0 h.
fn rows_30h(now: i64) -> Vec<Value> {
    vec![row(
        "01K6A0000000000000000000W5",
        "active",
        json!({"phase": "planning", "createdAt": rfc3339_of_unix(now - 60),
            "startWhen": {"at": rfc3339_of_unix(now + 6 * H)}}),
    )]
}

/// One delivered run of five hours and one run that starts at `now`: a runway of about 5.0 h, the working run ending last.
fn rows_5h(now: i64) -> Vec<Value> {
    vec![
        row(
            "01K6A0000000000000000000S7",
            "active",
            json!({"createdAt": rfc3339_of_unix(now)}),
        ),
        row(
            "01K6A0000000000000000000S2",
            "complete",
            json!({"createdAt": rfc3339_of_unix(now - 20 * H), "lastActivity": rfc3339_of_unix(now - 15 * H)}),
        ),
    ]
}

const ASK_SPARE: &str = "runway spare below 24 h: queue more work (ham \"<prompt>\" <target> --direct --backend spare --after 01K6A0000000000000000000S7 to start when it ends)";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1263b_the_ask_is_judged_per_backend_and_names_only_the_backend_below_the_setting() {
    let t = now();
    let work = serve(Spec {
        runs: Some(rows_30h(t)),
        decisions: none(),
    })
    .await;
    let spare = serve(Spec {
        runs: Some(rows_5h(t)),
        decisions: none(),
    })
    .await;
    // `lab` answers but refuses the run list: its health stays up, and it has no runway to judge.
    let lab = serve(Spec {
        runs: None,
        decisions: none(),
    })
    .await;
    let down = closed().await;
    let h = home(
        "ask",
        &tables(
            &[
                ("work", &at(work)),
                ("spare", &at(spare)),
                ("lab", &at(lab)),
                ("down", &down),
            ],
            "\n[run]\nrunway_ask_hours = 24\n",
        ),
    );
    let r = ham(&h, &["runs"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    let err: Vec<&str> = r.err.lines().collect();
    let runway: Vec<&str> = err
        .iter()
        .copied()
        .filter(|l| l.starts_with("runway "))
        .collect();
    assert_eq!(runway.len(), 3, "{}", said(&r));
    assert!(
        runway[0].starts_with("runway work: about 30.0 h "),
        "{}",
        said(&r)
    );
    assert!(
        runway[1].starts_with("runway spare: about 5.0 h "),
        "{}",
        said(&r)
    );
    assert_eq!(
        runway[2],
        ASK_SPARE,
        "one ask, for the 5 h backend: {}",
        said(&r)
    );
    // The backend whose run list was not read gets one line that names it, and the one that is down its banner.
    assert!(
        err.iter()
            .any(|l| l.starts_with("lab: its run list could not be read: ")),
        "{}",
        said(&r)
    );
    assert!(
        err.iter().any(|l| l.starts_with("down: not reachable: ")),
        "{}",
        said(&r)
    );

    // `--backend` reads that one backend: one runway and one ask, of that backend alone; no line for a backend this read did not ask.
    let aimed = ham(&h, &["runs", "--backend", "spare"]).await;
    assert_eq!(aimed.code, 0, "{}", said(&aimed));
    let lines: Vec<&str> = aimed
        .err
        .lines()
        .filter(|l| l.starts_with("runway "))
        .collect();
    assert_eq!(lines.len(), 2, "{}", said(&aimed));
    assert!(
        lines[0].starts_with("runway spare: about 5.0 h "),
        "{}",
        said(&aimed)
    );
    assert_eq!(lines[1], ASK_SPARE, "{}", said(&aimed));

    let j = ham(&h, &["runs", "--json"]).await;
    assert_eq!(j.code, 0, "{}", said(&j));
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    let list = v["runways"].as_array().unwrap();
    let backends: Vec<&str> = list
        .iter()
        .map(|x| x["backend"].as_str().unwrap())
        .collect();
    assert_eq!(backends, ["work", "spare"], "{v}");
    assert!(list[0].get("runwayAsk").is_none(), "{v}");
    assert_eq!(
        list[1]["runwayAsk"],
        json!({"belowHours": 24, "hours": 5.0, "after": "01K6A0000000000000000000S7"}),
        "{v}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1263b_two_aliases_of_one_stage_give_one_runway_line_naming_both_and_count_each_run_once()
{
    let t = now();
    let shared = serve(Spec {
        runs: Some(rows_5h(t)),
        decisions: none(),
    })
    .await;
    let other = serve(Spec {
        runs: Some(rows_30h(t)),
        decisions: none(),
    })
    .await;
    let h = home(
        "aliases",
        &tables(
            &[
                ("work", &at(shared)),
                ("spare", &again(shared)),
                ("other", &at(other)),
            ],
            "",
        ),
    );
    let r = ham(&h, &["runs"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    let runway: Vec<&str> = r.err.lines().filter(|l| l.starts_with("runway ")).collect();
    assert_eq!(runway.len(), 3, "{}", said(&r));
    assert!(
        runway[0].starts_with("runway work, spare: about 5.0 h (1 queued and working run, counted at 5.0 h, the measured time of 1 delivered run from start request to end); "),
        "{}",
        said(&r)
    );
    assert_eq!(
        runway[1],
        "runway work, spare below 24 h: queue more work (ham \"<prompt>\" <target> --direct --backend work --after 01K6A0000000000000000000S7 to start when it ends)",
        "{}",
        said(&r)
    );
    assert!(
        runway[2].starts_with("runway other: about 30.0 h "),
        "{}",
        said(&r)
    );

    let j = ham(&h, &["runs", "--json"]).await;
    assert_eq!(j.code, 0, "{}", said(&j));
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    let list = v["runways"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{v}");
    assert_eq!(list[0]["backend"], "work", "{v}");
    assert_eq!(list[0]["aliases"], json!(["work", "spare"]), "{v}");
    assert_eq!(
        (&list[0]["runs"], &list[0]["basisRuns"]),
        (&json!(1), &json!(1)),
        "{v}"
    );
    assert_eq!(list[1]["backend"], "other", "{v}");
    assert!(list[1].get("aliases").is_none(), "{v}");
}

/// Guard, green on the base too: with one backend `ham runs` prints its list, the runway line and the ask byte for byte as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1263b_one_backend_prints_the_runs_runway_and_ask_of_before() {
    let only = serve(Spec {
        runs: Some(vec![row("01K6A0000000000000000000D9", "active", json!({}))]),
        decisions: none(),
    })
    .await;
    let h = home("runs-one", &one(&at(only)));
    let r = ham(&h, &["runs"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    assert_eq!(
        r.out,
        "01K6A0000000000000000000D9  active (green)  s3-only  2026-11-04T10:00:09Z\n"
    );
    assert_eq!(
        r.err,
        "runway: about 0.0 h (1 queued and working run, counted at the 24 h limit of a run: no delivered run to measure); the queue runs out now\nrunway below 24 h: queue more work (ham \"<prompt>\" <target> --direct --after 01K6A0000000000000000000D9 to start when it ends)\n"
    );
    let j = ham(&h, &["runs", "--json"]).await;
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    assert!(v.get("runways").is_none(), "{v}");
    assert_eq!(
        v["runwayAsk"],
        json!({"belowHours": 24, "hours": 0.0, "after": "01K6A0000000000000000000D9"})
    );
    assert!(v["runs"][0].get("backend").is_none(), "{v}");
}

/// A stage that predates the list of decisions is named on standard error with the sentence that names `ham update`; the decisions of the
/// other backend are still listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1263b_decisions_name_a_backend_that_predates_the_list_with_ham_update() {
    let work = serve(Spec {
        runs: Some(Vec::new()),
        decisions: work_decisions(),
    })
    .await;
    let old = serve(Spec {
        runs: Some(Vec::new()),
        decisions: Value::Null,
    })
    .await;
    let h = home(
        "decisions-old",
        &tables(&[("work", &at(work)), ("old", &at(old))], ""),
    );
    let r = ham(&h, &["decisions"]).await;
    assert!(
        r.out
            .starts_with("run 01K6A0000000000000000000W1 on work  .ham/decisions/market.md\n"),
        "{}",
        said(&r)
    );
    assert_eq!(r.code, 1, "{}", said(&r));
    let named: Vec<&str> = r
        .err
        .lines()
        .filter(|l| l.starts_with("old: its decisions could not be read: "))
        .collect();
    assert_eq!(named.len(), 1, "{}", said(&r));
    assert!(named[0].contains("ham update"), "{}", said(&r));
}

/// The aliases of one stage need not stand side by side in `config.toml`: the deployment keeps the place of its first alias, and its line
/// names the aliases in config order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1263b_two_aliases_apart_in_the_config_keep_the_place_of_the_first() {
    let t = now();
    let shared = serve(Spec {
        runs: Some(rows_5h(t)),
        decisions: none(),
    })
    .await;
    let other = serve(Spec {
        runs: Some(rows_30h(t)),
        decisions: none(),
    })
    .await;
    let h = home(
        "aliases-apart",
        &tables(
            &[
                ("work", &at(shared)),
                ("other", &at(other)),
                ("spare", &again(shared)),
            ],
            "",
        ),
    );
    let r = ham(&h, &["runs"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    let heads: Vec<&str> = r
        .err
        .lines()
        .filter(|l| l.starts_with("runway ") && !l.contains(" below "))
        .map(|l| l.split(": about").next().unwrap_or(l))
        .collect();
    assert_eq!(
        heads,
        ["runway work, spare", "runway other"],
        "{}",
        said(&r)
    );
}

/// Review of issue 1263 (finding 1): the `--download` file over several backends labels each record with its own backend, also when an
/// option of an earlier record reads like the run line of a section (`Run: `...``): the option stays an option with no label after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1263bfix_download_labels_each_record_with_its_backend_whatever_its_options_say() {
    let mut tricky = decision(
        WORK_RUN,
        "active",
        ".ham/decisions/market.md",
        "Which market first?",
        "2026-12-11T09:00Z",
    );
    tricky["options"] = json!(["Run: `the old way`", "b: the other way"]);
    let work = serve(Spec {
        runs: Some(Vec::new()),
        decisions: json!({ "decisions": [tricky] }),
    })
    .await;
    let spare = serve(Spec {
        runs: Some(Vec::new()),
        decisions: spare_decisions(),
    })
    .await;
    let h = home(
        "download-labels",
        &tables(&[("work", &at(work)), ("spare", &at(spare))], ""),
    );
    let file = h.join("open.md");
    let d = ham(&h, &["decisions", "--download", file.to_str().unwrap()]).await;
    assert_eq!(d.code, 0, "{}", said(&d));
    let md = std::fs::read_to_string(&file).unwrap();
    assert!(
        md.contains("- Run: `01K6A0000000000000000000W1`\n- Backend: `work`\n"),
        "{md}"
    );
    assert!(
        md.contains("- Run: `01K6A0000000000000000000S1`\n- Backend: `spare`\n"),
        "{md}"
    );
    assert!(
        md.contains("- Run: `the old way`\n- b: the other way\n"),
        "the option keeps its place and gets no label: {md}"
    );
    assert_eq!(md.matches("- Backend: ").count(), 2, "{md}");
}

/// Review of issue 1263 (finding 3): in text mode a backend that could not be read makes the list partial, as `--json` says with
/// `partial: true`: after `no open decisions in your runs` of the backends that answered comes the line about runs not read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1263bfix_text_says_some_runs_could_not_be_read_when_a_backend_was_not_read() {
    let work = serve(Spec {
        runs: Some(Vec::new()),
        decisions: none(),
    })
    .await;
    let lab = closed().await;
    let h = home(
        "decisions-partial",
        &tables(&[("work", &at(work)), ("lab", &lab)], ""),
    );
    let r = ham(&h, &["decisions"]).await;
    assert_eq!(
        r.out,
        "no open decisions in your runs\nsome runs could not be read or were left out: ask again for the rest\n",
        "{}",
        said(&r)
    );
    assert_eq!(r.code, 1, "{}", said(&r));
    let j = ham(&h, &["decisions", "--json"]).await;
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    assert_eq!(v["partial"], true, "{v}");

    // With decisions listed, the line follows the list too.
    let spare = serve(Spec {
        runs: Some(Vec::new()),
        decisions: spare_decisions(),
    })
    .await;
    let h = home(
        "decisions-partial-listed",
        &tables(&[("spare", &at(spare)), ("lab", &lab)], ""),
    );
    let r = ham(&h, &["decisions"]).await;
    assert!(
        r.out.ends_with(
            "  Answer: ham continue 01K6A0000000000000000000S1 '<your answer>'\nsome runs could not be read or were left out: ask again for the rest\n"
        ),
        "{}",
        said(&r)
    );
}

/// Review of the fixes, a guard green on the base too: with one backend the `--download` file is written as before (the rewritten
/// `markdown`, now through `section` with no backend), byte for byte.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1263bfix_one_backend_download_writes_the_file_of_before() {
    let only = serve(Spec {
        runs: Some(Vec::new()),
        decisions: work_decisions(),
    })
    .await;
    let h = home("download-one", &one(&at(only)));
    let file = h.join("open.md");
    let d = ham(&h, &["decisions", "--download", file.to_str().unwrap()]).await;
    assert_eq!(d.code, 0, "{}", said(&d));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "# Open decisions\n\n## Which market first?\n\n- Run: `01K6A0000000000000000000W1`\n- Record: `.ham/decisions/market.md`\n- Pick: a\n- Needed by: 2026-12-11T09:00Z\n- Without an answer: the run keeps a\n- Answer with: `ham say 01K6A0000000000000000000W1 '<your answer>'`\n\nOptions:\n\n- a: one way\n- b: the other way\n"
    );
}

/// Review of the fixes (the rewritten `markdown`): with no decision in any backend that answered and one backend not read, the
/// file still says there are none, that some runs could not be read, and which backend.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1263bfix_download_with_no_decision_and_a_backend_not_read_says_both() {
    let work = serve(Spec {
        runs: Some(Vec::new()),
        decisions: none(),
    })
    .await;
    let lab = closed().await;
    let h = home(
        "download-none-partial",
        &tables(&[("work", &at(work)), ("lab", &lab)], ""),
    );
    let file = h.join("open.md");
    let d = ham(&h, &["decisions", "--download", file.to_str().unwrap()]).await;
    assert_eq!(d.code, 1, "{}", said(&d));
    let md = std::fs::read_to_string(&file).unwrap();
    assert!(
        md.starts_with(
            "# Open decisions\n\nNo open decisions in your runs.\n\nSome runs could not be read or were left out.\n"
        ),
        "{md}"
    );
    assert!(
        md.contains("\nThe decisions of the backend `lab` could not be read: "),
        "{md}"
    );
    assert!(!md.contains("- Backend: "), "{md}");
}

/// Review of issue 1263 (finding 2), a guard green on the base too: `ham runs --no-runway` leaves out the runway and the ask, and still
/// names a backend whose run list could not be read, as it names one that is down by its banner.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1263bfix_no_runway_still_names_a_backend_whose_run_list_was_not_read() {
    let t = now();
    let work = serve(Spec {
        runs: Some(rows_5h(t)),
        decisions: none(),
    })
    .await;
    let lab = serve(Spec {
        runs: None,
        decisions: none(),
    })
    .await;
    let down = closed().await;
    let h = home(
        "no-runway-unread",
        &tables(
            &[("work", &at(work)), ("lab", &at(lab)), ("down", &down)],
            "",
        ),
    );
    let r = ham(&h, &["runs", "--no-runway"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    assert!(
        r.err
            .lines()
            .any(|l| l.starts_with("down: not reachable: ")),
        "{}",
        said(&r)
    );
    assert!(
        !r.err.lines().any(|l| l.starts_with("runway")),
        "{}",
        said(&r)
    );
    assert_eq!(
        r.err
            .lines()
            .filter(|l| l.starts_with("lab: its run list could not be read: "))
            .count(),
        1,
        "{}",
        said(&r)
    );
}

/// Issue 1536: a stage that hands out the same page token again ends the list, which then still says that runs were left out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1536_a_token_that_comes_back_ends_the_list_of_decisions() {
    let only = serve(Spec {
        runs: Some(Vec::new()),
        decisions: json!({"decisions": [], "partial": true, "nextToken": "t"}),
    })
    .await;
    let h = home("decisions-same-token", &one(&at(only)));
    let r = ham(&h, &["decisions"]).await;
    assert_eq!(r.code, 0, "{}", said(&r));
    assert_eq!(
        r.out,
        "no open decisions in your runs\nsome runs could not be read or were left out: ask again for the rest\n",
        "{}",
        said(&r)
    );
}
