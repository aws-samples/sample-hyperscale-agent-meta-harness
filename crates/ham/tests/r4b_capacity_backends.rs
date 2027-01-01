//! Issue 1276 with the compiled `ham` against two loopback stand-in stages, `work` (the default) and `spare`. A start that `work` refuses with 422
//! `model-quota-zero` prints, after the refusal, one line on standard error that names `spare` and `--backend spare`; standard output and the exit
//! code are byte for byte those of a client with one backend, and `spare` is sent nothing but one read of its model list. A `spare` whose list
//! shows the quota of the same model as 0 is not offered; one whose list cannot be read is named as not read. A held start says it cannot move.
//! `ham watch` of a run that ended blocked because EC2 had no free capacity names `spare` once, without reading any model list. A client with
//! one backend prints what it printed and reads no other list. Nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::stages;

use serde_json::{Value, json};
use stages::{Log, Ran, ham, home, one, two};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const GLM: &str = "us.zai.glm-5.3";
const HELD_ON_WORK: &str = "01M9H00000000000000000W301";
const BLOCKED_ON_WORK: &str = "01M9H00000000000000000W302";
/// A follow-up of `HELD_ON_WORK` that ended blocked for no EC2 capacity: its summary names the run it continues.
const FOLLOW_UP_ON_WORK: &str = "01M9H00000000000000000W303";
const STARTED: &str = "01M9H00000000000000000S300";

/// The reason run-session writes for a start that found no EC2 capacity (its `CAPACITY_REASON`, then the service's words).
const CAPACITY: &str = "EC2 had no free capacity for the machine this --compute instances run asked for. Start the run again later, or start it with --compute microvm and it runs in the standard session. The service said: InvokeAgentRuntime: service error: RuntimeClientError: Insufficient EC2 capacity";
const OTHER_BLOCK: &str = "the session ended before any work was saved (no heartbeat for 600 s).";

const QUOTA_MESSAGE: &str = "GLM 5.3 (us.zai.glm-5.3) cannot run on this stage: its tokens-per-minute quota L-4A544964 is 0 in account 111111111111 (us-east-1), so every call of the model would be throttled. The run was not started. The account owner can raise the quota in Service Quotas (service Amazon Bedrock, quota code L-4A544964), or you can pick another model.";

const QUOTA_CAUSE: &str = "the tokens-per-minute quota of model us.zai.glm-5.3 is 0 in its account";

/// What `GET /v1/direct/models` answers.
#[derive(Clone, Copy)]
enum List {
    /// This build's list, every quota above 0.
    Fine,
    /// The same list with the quota of GLM 5.3 at 0.
    GlmZero,
    /// The same list with GLM 5.3 in another Region than this build's.
    GlmElsewhere,
    /// HTTP 500.
    Broken,
}

#[derive(Clone)]
struct Spec {
    /// A start (and a check) is refused with 422 `model-quota-zero`.
    quota_zero: bool,
    list: List,
    /// The runs it holds, with the reason each ended blocked with.
    runs: Vec<(&'static str, &'static str)>,
}

struct Stage {
    endpoint: String,
    log: Log,
}

impl Stage {
    fn calls(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn model_reads(&self) -> usize {
        self.calls()
            .iter()
            .filter(|c| *c == "GET /direct/v1/direct/models")
            .count()
    }

    /// Every call but a GET.
    fn writes(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|c| !c.starts_with("GET "))
            .collect()
    }
}

fn list_json(list: List) -> Value {
    let mut v =
        serde_json::to_value(control_api::direct_models::stage_list_of(None, None, None)).unwrap();
    for row in v["models"].as_array_mut().unwrap() {
        let zero = matches!(list, List::GlmZero) && row["id"] == GLM;
        row["tpmQuota"] = json!({"code": "L-0123ABCD", "account": "222222222222", "region": "us-east-1",
            "state": if zero { "zero" } else { "available" }, "value": if zero { 0 } else { 30_000_000 }});
        if matches!(list, List::GlmElsewhere) && row["id"] == GLM {
            row["region"] = json!("eu-west-1");
            row["tpmQuota"]["region"] = json!("eu-west-1");
        }
    }
    v
}

fn summary(id: &str, reason: &str) -> Value {
    let mut s = json!({"runId": id, "status": "blocked", "phase": "delivering", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-09T17:00:00Z", "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b",
        "statusReason": format!("blocked: {reason}"), "resumeMode": "none"});
    if id == FOLLOW_UP_ON_WORK {
        s["continueFrom"] = json!(HELD_ON_WORK);
    }
    s
}

fn event(run_id: &str, n: u32, kind: &str, value: Value) -> Value {
    json!({"schemaVersion": 1, "eventId": format!("01M9H0000000000000000000{n:02}"), "runId": run_id, "seq": n,
        "ts": "2026-12-09T17:00:00Z", "type": kind, "authority": "harness", "payload": {"kind": "inline", "value": value}})
}

fn answer(spec: &Spec, method: &str, route: &str, query: &str) -> (&'static str, Value) {
    let no_route = (
        "404 Not Found",
        json!({"code": "not-found", "message": "no such route"}),
    );
    match (method, route) {
        ("GET", "/direct/v1/direct/models") => match spec.list {
            List::Broken => (
                "500 Internal Server Error",
                json!({"code": "internal", "message": "the list failed"}),
            ),
            l => ("200 OK", list_json(l)),
        },
        ("POST", "/direct/v1/direct/runs" | "/direct/v1/direct/runs/check") if spec.quota_zero => (
            "422 Unprocessable Entity",
            json!({"code": "model-quota-zero", "message": QUOTA_MESSAGE}),
        ),
        ("POST", "/direct/v1/direct/runs") => {
            ("200 OK", json!({"runId": STARTED, "status": "active"}))
        }
        ("GET", r) => {
            let Some(rest) = r.strip_prefix("/direct/v1/runs/") else {
                return no_route;
            };
            let (id, tail) = rest.split_once('/').unwrap_or((rest, ""));
            let Some((_, why)) = spec.runs.iter().find(|(r, _)| *r == id) else {
                return (
                    "404 Not Found",
                    json!({"code": "not-found", "message": "no such run"}),
                );
            };
            match tail {
                "" => (
                    "200 OK",
                    json!({"summary": summary(id, why), "tokensUsed": 0, "costUsd": 0.0}),
                ),
                // The harness shard holds the end of the run; every other shard and every later page is empty.
                "events" if query.contains("shard=0") && !query.contains("after=") => (
                    "200 OK",
                    json!({"events": [
                        event(id, 1, "goal.blocked", json!({"reason": why})),
                        event(id, 2, "goal.status", json!({"status": "blocked", "phase": "delivering"})),
                        event(id, 3, "run.completed", json!({"status": "blocked"})),
                    ]}),
                ),
                "events" => ("200 OK", json!({"events": []})),
                "artifacts" => ("200 OK", json!({"artifacts": []})),
                _ => no_route,
            }
        }
        _ => no_route,
    }
}

async fn serve(spec: Spec) -> Stage {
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
                let mut words = head.split_whitespace();
                let method = words.next().unwrap_or_default().to_string();
                let target = words.next().unwrap_or_default().to_string();
                let (route, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
                seen.lock().unwrap().push(format!("{method} {route}"));
                let (status, reply) = answer(&spec, &method, route, query);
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

fn work(quota_zero: bool) -> Spec {
    Spec {
        quota_zero,
        list: List::Fine,
        runs: vec![
            (HELD_ON_WORK, OTHER_BLOCK),
            (BLOCKED_ON_WORK, CAPACITY),
            (FOLLOW_UP_ON_WORK, CAPACITY),
        ],
    }
}

fn spare(list: List) -> Spec {
    Spec {
        quota_zero: false,
        list,
        runs: vec![],
    }
}

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(ToString::to_string).collect()
}

fn start(extra: &[&str]) -> Vec<String> {
    let mut v = args(&[
        "add a test",
        "--s3-only",
        "--direct",
        "--no-rules",
        "--no-follow",
        "--model",
        GLM,
    ]);
    v.extend(args(extra));
    v
}

async fn run(h: &std::path::Path, v: &[String]) -> Ran {
    let refs: Vec<&str> = v.iter().map(String::as_str).collect();
    ham(h, &refs).await
}

/// The lines of standard error that the rule of issue 1276 writes.
fn rule_lines(err: &str) -> Vec<&str> {
    err.lines()
        .filter(|l| {
            l.contains("cannot take this run now") || l.contains("could not tell whether backend")
        })
        .collect()
}

fn offer() -> String {
    format!(
        "ham: backend work cannot take this run now ({QUOTA_CAUSE}); you can start it on spare with --backend spare. Nothing moves a run by itself."
    )
}

/// What a client with one backend prints for the same start against a stage like `work`.
async fn lone(label: &str, v: &[String]) -> (Ran, Stage) {
    let only = serve(work(true)).await;
    let h = home(label, &one(&only.endpoint));
    (run(&h, v).await, only)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r4b_a_start_refused_for_a_zero_quota_names_the_other_backend_and_keeps_stdout_and_exit() {
    let (w, s) = (serve(work(true)).await, serve(spare(List::Fine)).await);
    let h = home("r4b-quota", &two(&w.endpoint, &s.endpoint));
    let r = run(&h, &start(&[])).await;
    let (base, _) = lone("r4b-quota-one", &start(&[])).await;
    assert_eq!(
        (r.code, r.out.as_str()),
        (base.code, base.out.as_str()),
        "stdout and the exit code are those of one backend: {}",
        r.err
    );
    assert_eq!(r.code, 1, "{}", r.err);
    assert_eq!(rule_lines(&r.err), [offer().as_str()], "{}", r.err);
    // The refusal comes first, then the line; every other line of stderr is the one backend's.
    assert_eq!(
        r.err,
        format!("{}{}\n", base.err, offer()),
        "stderr is the refusal and one more line"
    );
    // Nothing is sent to spare but one read of its model list.
    assert_eq!(s.calls(), ["GET /direct/v1/direct/models"]);
    assert_eq!(w.writes(), ["POST /direct/v1/direct/runs"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r4b_a_backend_whose_quota_of_the_model_is_zero_too_is_not_offered() {
    let (w, s) = (serve(work(true)).await, serve(spare(List::GlmZero)).await);
    let h = home("r4b-both-zero", &two(&w.endpoint, &s.endpoint));
    let r = run(&h, &start(&[])).await;
    assert_eq!(r.code, 1, "{}", r.err);
    let lines = rule_lines(&r.err);
    assert_eq!(lines.len(), 1, "{}", r.err);
    assert!(!lines[0].contains("--backend spare"), "{}", r.err);
    assert!(
        lines[0].contains(
            "no other backend can take it now (spare: the quota of the model is 0 there too)"
        ),
        "{}",
        r.err
    );
    assert!(s.writes().is_empty(), "{:?}", s.calls());
}

/// Issue 1502: a run that names its Region is offered no backend whose list has the model in other Regions alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1502_a_backend_without_the_region_of_the_run_is_not_offered() {
    for (extra, offered) in [(&[][..], true), (&["--model-region", "us-east-1"], false)] {
        let (w, s) = (
            serve(work(true)).await,
            serve(spare(List::GlmElsewhere)).await,
        );
        let h = home("i1502-region", &two(&w.endpoint, &s.endpoint));
        let r = run(&h, &start(extra)).await;
        assert_eq!(r.code, 1, "{}", r.err);
        let lines = rule_lines(&r.err);
        assert_eq!(lines.len(), 1, "{}", r.err);
        assert_eq!(lines[0].contains("--backend spare"), offered, "{}", r.err);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r4b_a_backend_whose_model_list_cannot_be_read_is_named_as_not_read() {
    let (w, s) = (serve(work(true)).await, serve(spare(List::Broken)).await);
    let h = home("r4b-not-read", &two(&w.endpoint, &s.endpoint));
    let r = run(&h, &start(&[])).await;
    assert_eq!(r.code, 1, "{}", r.err);
    let lines = rule_lines(&r.err);
    assert_eq!(lines.len(), 2, "{}", r.err);
    assert!(!lines[0].contains("--backend spare"), "{}", r.err);
    assert!(
        lines[1].starts_with("ham: could not tell whether backend spare can take this run: its model list was not read ("),
        "{}",
        r.err
    );
    assert!(lines[1].contains("500"), "{}", r.err);
    assert!(s.writes().is_empty(), "{:?}", s.calls());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r4b_a_held_start_refused_for_a_zero_quota_says_it_starts_where_its_run_is() {
    let (w, s) = (serve(work(true)).await, serve(spare(List::Fine)).await);
    let h = home("r4b-held", &two(&w.endpoint, &s.endpoint));
    let r = run(&h, &start(&["--after", HELD_ON_WORK])).await;
    assert_eq!(r.code, 1, "{}", r.err);
    let lines = rule_lines(&r.err);
    assert_eq!(lines.len(), 1, "{}", r.err);
    assert!(
        lines[0].contains("starts where that run is, so this one cannot move")
            && lines[0].contains("--backend spare"),
        "{}",
        r.err
    );
    assert_eq!(s.model_reads(), 1, "{:?}", s.calls());
    assert!(s.writes().is_empty(), "{:?}", s.calls());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r4b_a_check_refused_for_a_zero_quota_names_the_other_backend() {
    let (w, s) = (serve(work(true)).await, serve(spare(List::Fine)).await);
    let h = home("r4b-check", &two(&w.endpoint, &s.endpoint));
    let mut v = start(&[]);
    v.push("--check".into());
    let r = run(&h, &v).await;
    let (base, _) = lone("r4b-check-one", &v).await;
    assert_eq!(
        (r.code, r.out.as_str()),
        (base.code, base.out.as_str()),
        "{}",
        r.err
    );
    assert_eq!(rule_lines(&r.err), [offer().as_str()], "{}", r.err);
    assert!(s.writes().is_empty(), "{:?}", s.calls());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r4b_watch_of_a_run_blocked_for_no_ec2_capacity_names_the_other_backend_once() {
    let (w, s) = (serve(work(false)).await, serve(spare(List::Fine)).await);
    let h = home("r4b-watch", &two(&w.endpoint, &s.endpoint));
    let r = run(&h, &args(&["watch", BLOCKED_ON_WORK])).await;
    let only = serve(work(false)).await;
    let base = run(
        &home("r4b-watch-one", &one(&only.endpoint)),
        &args(&["watch", BLOCKED_ON_WORK]),
    )
    .await;
    assert_eq!(
        (r.code, r.out.as_str()),
        (base.code, base.out.as_str()),
        "{}",
        r.err
    );
    assert!(
        r.out.contains("blocked: EC2 had no free capacity"),
        "{}",
        r.out
    );
    assert_eq!(
        rule_lines(&r.err),
        [
            "ham: backend work cannot take this run now (EC2 had no free capacity for the machine of --compute instances); you can start it on spare with --backend spare. Nothing moves a run by itself."
        ],
        "{}",
        r.err
    );
    // The cause is the account's capacity, not a model: no model list is read, and spare is only asked where the run is.
    assert_eq!(w.model_reads() + s.model_reads(), 0);
    assert!(s.writes().is_empty(), "{:?}", s.calls());
    assert!(
        s.calls()
            .iter()
            .all(|c| c == &format!("GET /direct/v1/runs/{BLOCKED_ON_WORK}")),
        "{:?}",
        s.calls()
    );
}

/// Guard, green on the base too: a run blocked for another reason gets no line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r4b_guard_watch_of_a_run_blocked_for_another_reason_prints_no_line() {
    let (w, s) = (serve(work(false)).await, serve(spare(List::Fine)).await);
    let h = home("r4b-watch-other", &two(&w.endpoint, &s.endpoint));
    let r = run(&h, &args(&["watch", HELD_ON_WORK])).await;
    assert_eq!(r.code, 12, "{}{}", r.out, r.err);
    assert!(rule_lines(&r.err).is_empty(), "{}", r.err);
    assert_eq!(w.model_reads() + s.model_reads(), 0);
}

/// Guard, green on the base too: a client with one backend prints what it printed, refused start or capacity, and reads no other list.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r4b_guard_one_backend_prints_what_it_printed_and_reads_no_other_list() {
    let (r, only) = lone("r4b-one", &start(&[])).await;
    assert_eq!(r.code, 1, "{}", r.err);
    assert_eq!(r.out, "");
    assert_eq!(
        r.err,
        format!("ham: POST /v1/direct/runs: HTTP 422: {QUOTA_MESSAGE} (model-quota-zero)\n")
    );
    // Its own model list is read before the start, as it always was (the model's row); there is no other list to read.
    assert_eq!(
        only.calls(),
        [
            "GET /direct/v1/direct/models",
            "POST /direct/v1/direct/runs"
        ]
    );
    let only = serve(work(false)).await;
    let r = run(
        &home("r4b-one-watch", &one(&only.endpoint)),
        &args(&["watch", BLOCKED_ON_WORK]),
    )
    .await;
    assert_eq!(r.code, 12, "{}{}", r.out, r.err);
    assert!(rule_lines(&r.err).is_empty(), "{}", r.err);
    assert_eq!(only.model_reads(), 0);
}

/// Guard, green on the base too: a start that the default backend takes reads no other backend.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r4b_guard_a_start_that_is_taken_reads_no_other_backend() {
    let (w, s) = (serve(work(false)).await, serve(spare(List::Fine)).await);
    let h = home("r4b-taken", &two(&w.endpoint, &s.endpoint));
    let r = run(&h, &start(&[])).await;
    assert_eq!(r.code, 10, "{}{}", r.out, r.err);
    assert_eq!(r.out, format!("started run {STARTED}\n"));
    assert!(rule_lines(&r.err).is_empty(), "{}", r.err);
    assert!(s.calls().is_empty(), "{:?}", s.calls());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r4b_watch_once_of_a_run_blocked_for_no_ec2_capacity_names_the_other_backend() {
    let (w, s) = (serve(work(false)).await, serve(spare(List::Fine)).await);
    let h = home("r4b-watch-once", &two(&w.endpoint, &s.endpoint));
    let v = args(&["watch", BLOCKED_ON_WORK, "--once"]);
    let r = run(&h, &v).await;
    let only = serve(work(false)).await;
    let base = run(&home("r4b-watch-once-one", &one(&only.endpoint)), &v).await;
    assert_eq!(
        (r.code, r.out.as_str()),
        (base.code, base.out.as_str()),
        "{}",
        r.err
    );
    assert_eq!(
        rule_lines(&r.err),
        [
            "ham: backend work cannot take this run now (EC2 had no free capacity for the machine of --compute instances); you can start it on spare with --backend spare. Nothing moves a run by itself."
        ],
        "{}",
        r.err
    );
    assert_eq!(w.model_reads() + s.model_reads(), 0);
    assert!(s.writes().is_empty(), "{:?}", s.calls());
}

/// The line of a run blocked for no EC2 capacity, for a run that follows no other.
const CAPACITY_LINE: &str = "ham: backend work cannot take this run now (EC2 had no free capacity for the machine of --compute instances); you can start it on spare with --backend spare. Nothing moves a run by itself.";

/// Review of issue 1276: a follow-up blocked for no EC2 capacity says it cannot move, in a followed watch and in `--once` alike; the run's own
/// backend is the only one asked for anything but where the run is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r4b_watch_of_a_follow_up_blocked_for_no_capacity_says_it_cannot_move() {
    for extra in [&[][..], &["--once"][..]] {
        let (w, s) = (serve(work(false)).await, serve(spare(List::Fine)).await);
        let h = home("r4b-watch-follow-up", &two(&w.endpoint, &s.endpoint));
        let mut v = args(&["watch", FOLLOW_UP_ON_WORK]);
        v.extend(args(extra));
        let r = run(&h, &v).await;
        let lines = rule_lines(&r.err);
        assert_eq!(lines.len(), 1, "{extra:?}: {}", r.err);
        assert!(
            lines[0].contains("starts where that run is, so this one cannot move")
                && lines[0].contains("--backend spare"),
            "{extra:?}: {}",
            r.err
        );
        assert!(
            s.writes().is_empty() && w.writes().is_empty(),
            "{:?} {:?}",
            w.calls(),
            s.calls()
        );
        assert_eq!(w.model_reads() + s.model_reads(), 0);
    }
}

/// Review of issue 1276: `ham watch --json` (followed and `--once`) prints the same line on standard error, and its standard output and exit code
/// are those of one backend.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r4b_watch_json_of_a_run_blocked_for_no_capacity_names_the_other_backend_on_stderr() {
    for extra in [&["--json"][..], &["--json", "--once"][..]] {
        let (w, s) = (serve(work(false)).await, serve(spare(List::Fine)).await);
        let h = home("r4b-watch-json", &two(&w.endpoint, &s.endpoint));
        let mut v = args(&["watch", BLOCKED_ON_WORK]);
        v.extend(args(extra));
        let r = run(&h, &v).await;
        let only = serve(work(false)).await;
        let base = run(&home("r4b-watch-json-one", &one(&only.endpoint)), &v).await;
        assert_eq!(
            (r.code, r.out.as_str()),
            (base.code, base.out.as_str()),
            "{extra:?}: {}",
            r.err
        );
        assert_eq!(rule_lines(&r.err), [CAPACITY_LINE], "{extra:?}: {}", r.err);
        assert!(rule_lines(&base.err).is_empty(), "{}", base.err);
    }
}
