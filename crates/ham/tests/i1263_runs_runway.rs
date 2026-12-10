//! Issue 1263: `ham runs` and `ham runs --json` with the runway of the deployment. Standard output keeps every byte it printed before; the
//! runway line ends standard error, and `--json` gains a top-level `runway` object beside `runs`. `--no-runway` leaves both out. The rows are
//! built relative to the real clock, because `ham runs` reads the time now from the system clock.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, Retry};
use ham::cli::{ExecContext, run_captured};
use ham::http::{ControlPlane, Response, TransportError};
use ham::link::{local_date_clock, local_date_clock_with};
use ham_core::command::parse;
use ham_core::config::Config;
use harness_protocol::common::rfc3339_of_unix;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const ARN: &str = "arn:aws:sts::111122223333:assumed-role/Admin/tester";
const H: i64 = 3_600;

#[derive(Default)]
struct Scripted {
    replies: Mutex<VecDeque<Value>>,
}

impl ControlPlane for Scripted {
    async fn call(
        &self,
        _method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let (status, body) = match self.replies.lock().unwrap().pop_front() {
            Some(b) => (200, b),
            None => (500, json!({"code": "unscripted", "message": path})),
        };
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body: serde_json::to_vec(&body).unwrap(),
        })
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        unreachable!("ham runs fetches nothing")
    }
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

fn run(id: &str, status: &str, extra: Value) -> Value {
    let mut v = json!({"runId": id, "status": status, "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-10-20T12:41:03Z", "ownerPrincipalArn": ARN});
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    v
}

/// Three delivered runs of one hour each, a run working for ten minutes and a run held until two hours from `now`: two counted runs,
/// the later of which ends at `now + 3 h`.
fn listing(now: i64) -> (Vec<Value>, i64) {
    let mut rows = vec![
        run(
            "01M5A00000000000000000W001",
            "active",
            json!({"createdAt": rfc3339_of_unix(now - 600)}),
        ),
        run(
            "01M5A00000000000000000H001",
            "active",
            json!({"phase": "planning", "createdAt": rfc3339_of_unix(now - 60),
                "startWhen": {"at": rfc3339_of_unix(now + 2 * H)}}),
        ),
    ];
    for i in 1..=3 {
        let created = now - (10 + i) * H;
        rows.push(run(
            &format!("01M5A00000000000000000D00{i}"),
            "complete",
            json!({"createdAt": rfc3339_of_unix(created), "lastActivity": rfc3339_of_unix(created + H),
                "outcome": "Estimate: 3 cycles. The work took 2 cycles."}),
        ));
    }
    (rows, now + 3 * H)
}

struct Wrote {
    code: i32,
    out: String,
    err: String,
}

async fn ham_runs(pages: Vec<Value>, extra: &[&str]) -> Wrote {
    let plane = Arc::new(Scripted::default());
    *plane.replies.lock().unwrap() = pages.into_iter().collect();
    let api = Api::new(plane).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    let mut argv = vec!["runs".to_string()];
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
        err: out.stderr_text(),
    }
}

/// The stdout the command printed before the runway: one `runs_row_line` per row.
fn lines_of(rows: &[Value]) -> String {
    rows.iter()
        .map(|r| {
            let row: ham_core::run_index::RunRow = serde_json::from_value(r.clone()).unwrap();
            format!("{}\n", ham::cli::runs_row_line(&row))
        })
        .collect()
}

/// Issue 1264: the ask that follows the runway line of [`listing`] at the default of `run.runway_ask_hours` (24): the held run ends last.
const ASK: &str = "runway below 24 h: queue more work (ham \"<prompt>\" <target> --direct --after 01M5A00000000000000000H001 to start when it ends)";

fn line_of(end: i64) -> String {
    format!(
        "runway: about 3.0 h (2 queued and working runs, each counted at 1.0 h, the measured median of the last 3 delivered runs from start request to end); the queue runs out at about {}",
        local_date_clock(end)
    )
}

#[tokio::test]
async fn i1263_runs_prints_the_same_stdout_and_ends_stderr_with_the_runway_line() {
    let (rows, end) = listing(now());
    let p = ham_runs(vec![json!({ "runs": rows.clone() })], &[]).await;
    assert_eq!(p.code, 0, "{}", p.err);
    assert_eq!(
        p.out,
        lines_of(&rows),
        "standard output is one line per run"
    );
    // Issue 1264: 3.0 h is below the default of `run.runway_ask_hours` (24), so the ask follows the runway line.
    assert_eq!(p.err, format!("{}\n{}\n", line_of(end), ASK));
}

#[tokio::test]
async fn i1263_the_runway_line_follows_the_hidden_probes_note() {
    let (mut rows, end) = listing(now());
    // A working probe run is neither listed nor counted.
    rows.push(run(
        "01M5A00000000000000000P001",
        "active",
        json!({"kind": "probe", "createdAt": rfc3339_of_unix(now())}),
    ));
    let p = ham_runs(vec![json!({ "runs": rows.clone() })], &[]).await;
    assert_eq!(p.out, lines_of(&rows[..rows.len() - 1]));
    assert_eq!(
        p.err,
        format!(
            "1 probe run hidden; ham runs --probes shows it\n{}\n{ASK}\n",
            line_of(end)
        )
    );
}

#[tokio::test]
async fn i1263_runs_json_carries_the_runway_beside_the_runs_it_carried_before() {
    let (rows, end) = listing(now());
    let with = ham_runs(vec![json!({ "runs": rows.clone() })], &["--json"]).await;
    let without = ham_runs(
        vec![json!({ "runs": rows.clone() })],
        &["--json", "--no-runway"],
    )
    .await;
    assert_eq!((with.code, without.code), (0, 0));
    assert_eq!(with.err, "", "--json writes the runway in the JSON only");
    let v: Value = serde_json::from_str(with.out.trim()).unwrap();
    let w: Value = serde_json::from_str(without.out.trim()).unwrap();
    assert_eq!(v["runs"], w["runs"]);
    let mut keys: Vec<&String> = v.as_object().unwrap().keys().collect();
    keys.sort();
    // Issue 1264: the runway is below the default of `run.runway_ask_hours`, so `runwayAsk` sits beside it.
    assert_eq!(keys, ["runs", "runway", "runwayAsk"]);
    assert_eq!(
        v["runway"],
        json!({"hours": 3.0, "endsAt": rfc3339_of_unix(end), "runs": 2, "basis": "median",
            "basisRuns": 3, "basisSeconds": H})
    );
    assert_eq!(
        w.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["runs"],
        "--no-runway prints what the command printed before"
    );
}

#[tokio::test]
async fn i1263_no_runway_leaves_the_line_out() {
    let (rows, _) = listing(now());
    let p = ham_runs(vec![json!({ "runs": rows.clone() })], &["--no-runway"]).await;
    assert_eq!(p.code, 0);
    assert_eq!(p.out, lines_of(&rows));
    assert_eq!(p.err, "");
}

#[tokio::test]
async fn i1263_a_listing_of_finished_runs_prints_none_queued() {
    let (rows, _) = listing(now());
    let finished: Vec<Value> = rows
        .into_iter()
        .filter(|r| r["status"] == "complete")
        .collect();
    let p = ham_runs(vec![json!({ "runs": finished.clone() })], &[]).await;
    assert_eq!(p.out, lines_of(&finished));
    // Issue 1264: nothing queued is below the default of `run.runway_ask_hours`, so the ask follows.
    assert_eq!(
        p.err,
        "runway: none queued\nrunway below 24 h: nothing queued: queue work (ham \"<prompt>\" <target> --direct)\n"
    );
    let j = ham_runs(vec![json!({ "runs": finished })], &["--json"]).await;
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    assert_eq!(
        v["runway"],
        json!({"hours": 0.0, "runs": 0, "basis": "median", "basisRuns": 3, "basisSeconds": H})
    );
}

#[tokio::test]
async fn i1263_a_run_without_history_counts_the_limit_of_a_run() {
    let at = now();
    let rows = vec![run(
        "01M5A00000000000000000W001",
        "active",
        json!({"createdAt": rfc3339_of_unix(at)}),
    )];
    let p = ham_runs(vec![json!({ "runs": rows })], &[]).await;
    assert!(
        p.err.starts_with("runway: about 24.0 h (1 queued and working run, counted at the 24 h limit of a run: no delivered run to measure); the queue runs out at about "),
        "{}",
        p.err
    );
}

#[test]
fn i1263_the_local_end_has_the_date_the_time_and_the_zone() {
    // 2026-12-09T12:00:00Z.
    let at = 1_796_817_600;
    assert_eq!(
        local_date_clock_with("date", at, Some("America/Denver")),
        "2026-12-09 05:00 MST"
    );
    assert_eq!(
        local_date_clock_with("date", at + 20 * H, Some("UTC")),
        "2026-12-10 08:00 UTC"
    );
    // No `date` program: the UTC time, which is still a time the reader can use.
    assert_eq!(
        local_date_clock_with("/nonexistent/date", at, Some("America/Denver")),
        "2026-12-09 12:00 UTC"
    );
}

/// A stage that answers every list read with `rows`.
struct Stage {
    rows: Vec<Value>,
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        _method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let (status, body) = if path.starts_with("/v1/runs") && !path.starts_with("/v1/runs/") {
            (200, json!({ "runs": self.rows }))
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
        unreachable!("ham runs fetches nothing")
    }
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

async fn ham_runs_on_backends(planes: Vec<(&str, Option<Vec<Value>>)>, extra: &[&str]) -> Wrote {
    use ham::backends::{Backends, BoxBuild, BuildFailure};
    let defs: Vec<_> = planes.iter().map(|(a, _)| def(a)).collect();
    let stages: Arc<Mutex<BTreeMap<String, Option<Vec<Value>>>>> = Arc::new(Mutex::new(
        planes
            .into_iter()
            .map(|(a, r)| (a.to_string(), r))
            .collect(),
    ));
    let factory = move |d: ham_core::backends::BackendDef| -> BoxBuild<Stage> {
        let r = match stages.lock().unwrap().remove(&d.alias).flatten() {
            Some(rows) => Ok(Stage { rows }),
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
    let mut argv = vec!["runs".to_string()];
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
        err: out.stderr_text(),
    }
}

#[tokio::test]
async fn i1263_two_backends_give_one_runway_each_counted_from_their_own_rows() {
    let at = now();
    let (rows, end) = listing(at);
    // `spare` has one working run and no history: it counts the limit of a run.
    let spare = vec![run(
        "01M5A00000000000000000S001",
        "active",
        json!({"createdAt": rfc3339_of_unix(at)}),
    )];
    let backends = || {
        vec![
            ("default", Some(rows.clone())),
            ("spare", Some(spare.clone())),
            ("lab", None),
        ]
    };
    let p = ham_runs_on_backends(backends(), &[]).await;
    assert_eq!(p.code, 0, "{}", p.err);
    assert_eq!(p.out.lines().count(), 6, "{}", p.out);
    let err: Vec<&str> = p.err.lines().collect();
    // Issue 1264: `default` is below the default of `run.runway_ask_hours`, so its ask follows its runway line; `spare` (24.0 h) asks nothing.
    assert_eq!(err.len(), 4, "{}", p.err);
    assert_eq!(
        err[0],
        line_of(end).replacen("runway:", "runway default:", 1)
    );
    assert_eq!(
        err[1],
        ASK.replacen("runway below", "runway default below", 1)
            .replacen("--direct --after", "--direct --backend default --after", 1)
    );
    assert!(
        err[2].starts_with("runway spare: about 24.0 h (1 queued and working run, counted at the 24 h limit of a run: no delivered run to measure); "),
        "{}",
        err[2]
    );
    assert!(
        err[3].starts_with("lab: "),
        "the banner of the backend that did not answer comes last: {}",
        p.err
    );

    let j = ham_runs_on_backends(backends(), &["--json"]).await;
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    assert!(v.get("runway").is_none(), "{v}");
    let list = v["runways"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{v}");
    assert_eq!(
        list[0],
        json!({"backend": "default", "hours": 3.0, "endsAt": rfc3339_of_unix(end), "runs": 2,
            "basis": "median", "basisRuns": 3, "basisSeconds": H,
            "runwayAsk": {"belowHours": 24, "hours": 3.0, "after": "01M5A00000000000000000H001"}})
    );
    assert_eq!(list[1]["backend"], "spare");
    assert_eq!(list[1]["basis"], "ceiling");
    assert_eq!(list[1]["runs"], 1);

    let none = ham_runs_on_backends(backends(), &["--json", "--no-runway"]).await;
    let w: Value = serde_json::from_str(none.out.trim()).unwrap();
    assert!(
        w.get("runways").is_none() && w.get("runway").is_none(),
        "{w}"
    );
    assert_eq!(w["runs"], v["runs"]);
}
