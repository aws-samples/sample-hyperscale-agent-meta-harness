//! Issue 1273, point 3: with two backends or more, every line of `ham resume --all --dry-run` names the backend of its run (` on <alias>`
//! after the run id), the skipped runs too, and `--json` gives every object a `backend` member: the backend the merged list read taught.
//! A client with one backend prints and writes what it did before. Stand-in planes record every call; nothing leaves the process.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, Retry};
use ham::backends::{Backends, BoxBuild, BuildFailure};
use ham::cli::{ExecContext, run_captured};
use ham::http::{ControlPlane, Response, TransportError};
use ham_core::command::parse;
use ham_core::config::Config;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ARN: &str = "arn:aws:sts::111122223333:assumed-role/Admin/tester";
const W1: &str = "01M5A00000000000000000W001";
const W2: &str = "01M5A00000000000000000W002";
const S1: &str = "01M5A00000000000000000S001";
const S2: &str = "01M5A00000000000000000S002";

type Log = Arc<Mutex<Vec<String>>>;

/// A stage that answers the list with `rows`, every events read with no events, and refuses the rest.
struct Stage {
    rows: Vec<Value>,
    log: Log,
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.log.lock().unwrap().push(format!("{method} {path}"));
        let route = path.split('?').next().unwrap_or_default();
        let (status, body) = if method == "GET" && route == "/v1/runs" {
            (200, json!({ "runs": self.rows }))
        } else if method == "GET" && route.ends_with("/events") {
            (200, json!({ "events": [] }))
        } else {
            (404, json!({"code": "not-found", "message": path}))
        };
        let mut headers = BTreeMap::new();
        headers.insert("x-hamh-backend-version".to_string(), "5.62".to_string());
        Ok(Response {
            status,
            headers,
            body: serde_json::to_vec(&body).unwrap(),
        })
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        unreachable!("a dry run fetches nothing")
    }
}

fn run(id: &str, status: &str, mode: &str, at: &str) -> Value {
    json!({"runId": id, "status": status, "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": at, "ownerPrincipalArn": ARN, "resumeMode": mode,
        "statusReason": "total_time: the run used the total time it was given", "session": 2})
}

/// `work` holds a paused run to resume and a stalled run with nothing to continue from; `spare` the same, the other way round.
fn work_rows() -> Vec<Value> {
    vec![
        run(W2, "paused", "follow_up", "2026-12-09T10:00:09Z"),
        run(W1, "stalled", "none", "2026-12-09T10:00:01Z"),
    ]
}

fn spare_rows() -> Vec<Value> {
    vec![
        run(S2, "stalled", "follow_up", "2026-12-09T10:00:07Z"),
        run(S1, "paused", "none", "2026-12-09T10:00:03Z"),
    ]
}

fn def(alias: &str) -> ham_core::backends::BackendDef {
    ham_core::backends::BackendDef {
        alias: alias.into(),
        api_endpoint: Some(format!("https://{alias}.example/direct")),
        region: None,
        aws_profile: Some(alias.into()),
        customer_content: false,
    }
}

struct Wrote {
    code: i32,
    out: String,
    log: Log,
}

/// `ham resume --all --dry-run <extra>` against the stand-ins `stages` (alias, rows), through the set of backends.
async fn dry_run(stages: Vec<(&str, Vec<Value>)>, extra: &[&str]) -> Wrote {
    let log: Log = Arc::default();
    let defs: Vec<_> = stages.iter().map(|(a, _)| def(a)).collect();
    let by_alias: Arc<Mutex<BTreeMap<String, Vec<Value>>>> = Arc::new(Mutex::new(
        stages
            .into_iter()
            .map(|(a, r)| (a.to_string(), r))
            .collect(),
    ));
    let seen = Arc::clone(&log);
    let factory = move |d: ham_core::backends::BackendDef| -> BoxBuild<Stage> {
        let r = match by_alias.lock().unwrap().remove(&d.alias) {
            Some(rows) => Ok(Stage {
                rows,
                log: Arc::clone(&seen),
            }),
            None => Err(BuildFailure {
                text: "not reachable here".into(),
                credentials: false,
            }),
        };
        Box::pin(async move { r })
    };
    let plane = Backends::connect(defs, None, factory).await.unwrap();
    let api = Api::new(Arc::new(plane)).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    let mut argv: Vec<String> = ["resume", "--all", "--dry-run"]
        .iter()
        .map(ToString::to_string)
        .collect();
    argv.extend(extra.iter().map(ToString::to_string));
    let invocation = parse(&argv).unwrap();
    let env = |_: &str| None;
    let downloads = std::env::temp_dir();
    let out = run_captured(
        &invocation,
        &ExecContext {
            api: &api,
            cfg: &Config::default(),
            downloads: &downloads,
            chunk: 16 << 20,
            env: &env,
            stdin: None,
        },
    )
    .await;
    Wrote {
        code: out.code,
        out: out.stdout_text(),
        log,
    }
}

fn posts(log: &Log) -> Vec<String> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|l| l.starts_with("POST"))
        .cloned()
        .collect()
}

const FOLLOW: &str = "would start a follow-up run, a new run billed like any run";
const NOTHING: &str = "skipped: nothing was delivered to continue from";

#[tokio::test]
async fn i1273_every_line_of_the_dry_run_names_the_backend_of_its_run() {
    let p = dry_run(vec![("work", work_rows()), ("spare", spare_rows())], &[]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    assert!(posts(&p.log).is_empty(), "a dry run starts nothing");
    let lines: Vec<&str> = p.out.lines().collect();
    // The merged list is newest first: W2 (work), S2 (spare), S1 (spare), W1 (work); the runs to resume come first, then the skipped ones.
    assert_eq!(
        lines,
        [
            format!("run {W2} on work: {FOLLOW}"),
            format!("run {S2} on spare: {FOLLOW}"),
            format!("run {S1} on spare: {NOTHING}"),
            format!("run {W1} on work: {NOTHING}"),
        ],
        "{}",
        p.out
    );
}

#[tokio::test]
async fn i1273_every_object_of_the_dry_run_json_has_the_backend_of_its_run() {
    let p = dry_run(
        vec![("work", work_rows()), ("spare", spare_rows())],
        &["--json"],
    )
    .await;
    assert_eq!(p.code, 0, "{}", p.out);
    assert!(posts(&p.log).is_empty());
    let objects: Vec<Value> = p
        .out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let reason = "nothing was delivered to continue from";
    assert_eq!(
        objects,
        [
            json!({"runId": W2, "result": "would-resume", "mode": "follow_up", "backend": "work"}),
            json!({"runId": S2, "result": "would-resume", "mode": "follow_up", "backend": "spare"}),
            json!({"runId": S1, "result": "skipped", "reason": reason, "backend": "spare"}),
            json!({"runId": W1, "result": "skipped", "reason": reason, "backend": "work"}),
        ]
    );
}

/// A run that two backends list and the client cannot place cannot be named: its lines say so and its object has `backend: null`. Since
/// issue 1302 two aliases of one stage are placed (`on work,spare`, `d1302fix_review.rs`), so the two backends here are two different
/// stages that hold one run id: each also lists an older run the other lacks.
#[tokio::test]
async fn i1273_a_run_listed_by_two_backends_names_none_and_says_so() {
    let both = run(W2, "paused", "follow_up", "2026-12-09T10:00:09Z");
    let only = |id: &str| run(id, "complete", "none", "2026-12-09T10:00:01Z");
    let stages = || {
        vec![
            ("work", vec![both.clone(), only(W1)]),
            ("spare", vec![both.clone(), only(S1)]),
        ]
    };
    let p = dry_run(stages(), &[]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    for line in p.out.lines() {
        assert!(
            line.starts_with(&format!("run {W2} (its backend is not known): ")),
            "{}",
            p.out
        );
    }
    assert!(p.out.contains(FOLLOW), "{}", p.out);
    let j = dry_run(stages(), &["--json"]).await;
    for l in j.out.lines() {
        let v: Value = serde_json::from_str(l).unwrap();
        assert_eq!(v["backend"], Value::Null, "{l}");
        assert!(v.as_object().unwrap().contains_key("backend"), "{l}");
    }
}

/// Guard, green on the base too: with one backend the dry run prints and writes the bytes of before (no backend in any line or object).
#[tokio::test]
async fn i1273_one_backend_prints_the_dry_run_of_before() {
    let p = dry_run(vec![("default", work_rows())], &[]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    assert_eq!(
        p.out,
        format!("run {W2}: {FOLLOW}\nrun {W1}: {NOTHING}\n"),
        "{}",
        p.out
    );
    let j = dry_run(vec![("default", work_rows())], &["--json"]).await;
    assert_eq!(
        j.out,
        format!(
            "{}\n{}\n",
            json!({"runId": W2, "result": "would-resume", "mode": "follow_up"}),
            json!({"runId": W1, "result": "skipped", "reason": "nothing was delivered to continue from"})
        )
    );
    assert!(posts(&p.log).is_empty() && posts(&j.log).is_empty());
}
