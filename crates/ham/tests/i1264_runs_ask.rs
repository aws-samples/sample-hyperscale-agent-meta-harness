//! Issue 1264: `ham runs` asks for new work when the runway it shows is below `run.runway_ask_hours` (24 by default, 0 off). The ask is one
//! line on standard error right after the runway line it belongs to, naming the counted run that ends last as the run to start behind, and
//! `--json` carries it as `runwayAsk` beside `runway`. Standard output keeps every byte it printed. The rows are built relative to the real
//! clock, because `ham runs` reads the time now from the system clock.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::cli::{ExecContext, run_captured};
use ham::http::{ControlPlane, Response, TransportError};
use ham_core::command::parse;
use ham_core::config::{Config, parse_config};
use harness_protocol::common::rfc3339_of_unix;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const ARN: &str = "arn:aws:sts::111122223333:assumed-role/Admin/tester";
const H: i64 = 3_600;
const WORKING: &str = "01M5A00000000000000000W001";
const HELD: &str = "01M5A00000000000000000H001";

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
/// of which the held one ends last, at `now + 3 h`, so the runway is 3.0 h.
fn listing(now: i64) -> Vec<Value> {
    let mut rows = vec![
        run(
            WORKING,
            "active",
            json!({"createdAt": rfc3339_of_unix(now - 600)}),
        ),
        run(
            HELD,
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
            json!({"createdAt": rfc3339_of_unix(created), "lastActivity": rfc3339_of_unix(created + H)}),
        ));
    }
    rows
}

struct Wrote {
    code: i32,
    out: String,
    err: String,
}

async fn ham_runs_with(cfg: &Config, rows: Vec<Value>, extra: &[&str]) -> Wrote {
    let plane = Arc::new(Scripted::default());
    plane
        .replies
        .lock()
        .unwrap()
        .push_back(json!({ "runs": rows }));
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
            cfg,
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

async fn ham_runs(rows: Vec<Value>, extra: &[&str]) -> Wrote {
    ham_runs_with(&Config::default(), rows, extra).await
}

fn cfg_hours(hours: u32) -> Config {
    parse_config(&format!(
        "configVersion = 1\n[run]\nrunway_ask_hours = {hours}\n"
    ))
    .unwrap()
}

fn ask_after(below: u32, id: &str) -> String {
    format!(
        "runway below {below} h: queue more work (ham \"<prompt>\" <target> --direct --after {id} to start when it ends)"
    )
}

#[tokio::test]
async fn i1264_below_the_setting_stderr_ends_with_the_runway_line_then_the_ask() {
    let rows = listing(now());
    let asked = ham_runs(rows.clone(), &[]).await;
    let off = ham_runs_with(&cfg_hours(0), rows, &[]).await;
    assert_eq!((asked.code, off.code), (0, 0), "{}{}", asked.err, off.err);
    assert_eq!(
        asked.out, off.out,
        "standard output is the same, byte for byte"
    );
    let runway: Vec<&str> = off.err.lines().collect();
    assert_eq!(runway.len(), 1, "{}", off.err);
    assert!(runway[0].starts_with("runway: about 3.0 h "), "{}", off.err);
    assert_eq!(
        asked.err,
        format!("{}\n{}\n", runway[0], ask_after(24, HELD)),
        "the ask follows the runway line and names the run that ends last"
    );
}

#[tokio::test]
async fn i1264_runs_json_carries_the_ask_beside_the_runway_and_the_runs() {
    let rows = listing(now());
    let asked = ham_runs(rows.clone(), &["--json"]).await;
    let off = ham_runs_with(&cfg_hours(0), rows, &["--json"]).await;
    assert_eq!((asked.code, off.code), (0, 0));
    assert_eq!(asked.err, "", "--json writes the ask in the JSON only");
    let v: Value = serde_json::from_str(asked.out.trim()).unwrap();
    let w: Value = serde_json::from_str(off.out.trim()).unwrap();
    assert_eq!(v["runs"], w["runs"]);
    assert_eq!(v["runway"], w["runway"]);
    let mut keys: Vec<&String> = v.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["runs", "runway", "runwayAsk"]);
    assert_eq!(
        v["runwayAsk"],
        json!({"belowHours": 24, "hours": 3.0, "after": HELD})
    );
    let mut off_keys: Vec<&String> = w.as_object().unwrap().keys().collect();
    off_keys.sort();
    assert_eq!(off_keys, ["runs", "runway"], "no runwayAsk at 0");
}

#[tokio::test]
async fn i1264_setting_zero_keeps_the_runway_line_and_prints_no_ask() {
    let p = ham_runs_with(&cfg_hours(0), listing(now()), &[]).await;
    assert_eq!(p.code, 0);
    assert_eq!(p.err.lines().count(), 1, "{}", p.err);
    assert!(p.err.starts_with("runway: about 3.0 h "), "{}", p.err);
    assert!(!p.err.contains("runway below"), "{}", p.err);
}

#[tokio::test]
async fn i1264_a_runway_above_the_setting_prints_no_ask() {
    let rows = listing(now());
    let p = ham_runs_with(&cfg_hours(1), rows.clone(), &[]).await;
    assert_eq!(p.err.lines().count(), 1, "3.0 h is above 1 h: {}", p.err);
    let j = ham_runs_with(&cfg_hours(1), rows, &["--json"]).await;
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    assert!(v.get("runwayAsk").is_none(), "{v}");
    // A fresh working run with no delivered run is counted at the 24 h limit of a run: 24.0 h is not below 24 h.
    let fresh = vec![run(
        WORKING,
        "active",
        json!({"createdAt": rfc3339_of_unix(now())}),
    )];
    let p = ham_runs(fresh, &[]).await;
    assert_eq!(p.err.lines().count(), 1, "{}", p.err);
    assert!(p.err.starts_with("runway: about 24.0 h "), "{}", p.err);
}

#[tokio::test]
async fn i1264_no_runway_leaves_out_the_runway_and_the_ask() {
    let rows = listing(now());
    let p = ham_runs(rows.clone(), &["--no-runway"]).await;
    assert_eq!(p.code, 0);
    assert_eq!(p.err, "");
    let j = ham_runs(rows, &["--json", "--no-runway"]).await;
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    assert_eq!(v.as_object().unwrap().keys().collect::<Vec<_>>(), ["runs"]);
}

#[tokio::test]
async fn i1264_a_listing_of_finished_runs_asks_for_work_with_nothing_queued() {
    let finished: Vec<Value> = listing(now())
        .into_iter()
        .filter(|r| r["status"] == "complete")
        .collect();
    let p = ham_runs(finished.clone(), &[]).await;
    assert_eq!(
        p.err,
        "runway: none queued\nrunway below 24 h: nothing queued: queue work (ham \"<prompt>\" <target> --direct)\n"
    );
    let j = ham_runs(finished, &["--json"]).await;
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    assert_eq!(v["runwayAsk"], json!({"belowHours": 24, "hours": 0.0}));
}

#[tokio::test]
async fn i1264_the_ask_follows_the_hidden_probes_note_and_the_runway_line() {
    let mut rows = listing(now());
    rows.push(run(
        "01M5A00000000000000000P001",
        "active",
        json!({"kind": "probe", "createdAt": rfc3339_of_unix(now())}),
    ));
    let p = ham_runs(rows, &[]).await;
    let err: Vec<&str> = p.err.lines().collect();
    assert_eq!(err.len(), 3, "{}", p.err);
    assert_eq!(err[0], "1 probe run hidden; ham runs --probes shows it");
    assert!(err[1].starts_with("runway: about 3.0 h "), "{}", p.err);
    assert_eq!(err[2], ask_after(24, HELD));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1264_ham_config_set_changes_what_the_next_ham_runs_prints() {
    use home::{ham, home, new_run, text};
    let fake = support::Fake::start().await;
    // One fresh working run and no delivered run: the runway is the 24 h limit of a run, which is not below the default of 24 h.
    let id = new_run(&fake, "i1264-runway-ask").await;
    let h = home(&fake, "i1264-runs-ask");
    let before = ham(&h, &["runs"]).await;
    assert_eq!(before.status.code(), Some(0), "{}", text(&before.stderr));
    let err = text(&before.stderr);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.starts_with("runway: about 24.0 h "), "{err}");

    let set = ham(&h, &["config", "set", "run.runway_ask_hours", "25"]).await;
    assert_eq!(set.status.code(), Some(0), "{}", text(&set.stderr));
    let asked = ham(&h, &["runs"]).await;
    assert_eq!(text(&asked.stdout), text(&before.stdout));
    let lines: Vec<String> = text(&asked.stderr).lines().map(String::from).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0], err.trim_end());
    assert_eq!(lines[1], ask_after(25, &id));

    let set = ham(&h, &["config", "set", "run.runway_ask_hours", "0"]).await;
    assert_eq!(set.status.code(), Some(0), "{}", text(&set.stderr));
    let off = ham(&h, &["runs"]).await;
    assert_eq!(
        text(&off.stderr).lines().count(),
        1,
        "{}",
        text(&off.stderr)
    );

    let refused = ham(&h, &["config", "set", "run.runway_ask_hours", "721"]).await;
    assert_ne!(refused.status.code(), Some(0));
    assert!(
        text(&refused.stderr).contains("hours from 0 to 720"),
        "{}",
        text(&refused.stderr)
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
async fn i1264_two_backends_give_each_its_own_ask_after_its_own_runway_line() {
    let at = now();
    let rows = listing(at);
    // `spare` has one fresh working run and no history (24.0 h, no ask); `idle` only finished runs (nothing queued).
    let spare = vec![run(
        "01M5A00000000000000000S001",
        "active",
        json!({"createdAt": rfc3339_of_unix(at)}),
    )];
    let idle: Vec<Value> = listing(at)
        .into_iter()
        .filter(|r| r["status"] == "complete")
        .map(|mut r| {
            let id = r["runId"].as_str().unwrap().replace("D00", "I00");
            r["runId"] = json!(id);
            r
        })
        .collect();
    let backends = || {
        vec![
            ("default", Some(rows.clone())),
            ("spare", Some(spare.clone())),
            ("idle", Some(idle.clone())),
            ("lab", None),
        ]
    };
    let p = ham_runs_on_backends(backends(), &[]).await;
    assert_eq!(p.code, 0, "{}", p.err);
    let err: Vec<&str> = p.err.lines().collect();
    assert_eq!(err.len(), 6, "{}", p.err);
    assert!(
        err[0].starts_with("runway default: about 3.0 h "),
        "{}",
        p.err
    );
    assert_eq!(
        err[1],
        format!(
            "runway default below 24 h: queue more work (ham \"<prompt>\" <target> --direct --backend default --after {HELD} to start when it ends)"
        )
    );
    assert!(
        err[2].starts_with("runway spare: about 24.0 h "),
        "{}",
        p.err
    );
    assert_eq!(err[3], "runway idle: none queued");
    assert_eq!(
        err[4],
        "runway idle below 24 h: nothing queued: queue work (ham \"<prompt>\" <target> --direct --backend idle)"
    );
    assert!(
        err[5].starts_with("lab: "),
        "the banner comes last: {}",
        p.err
    );

    let j = ham_runs_on_backends(backends(), &["--json"]).await;
    let v: Value = serde_json::from_str(j.out.trim()).unwrap();
    assert!(
        v.get("runwayAsk").is_none() && v.get("runway").is_none(),
        "{v}"
    );
    let list = v["runways"].as_array().unwrap();
    assert_eq!(list.len(), 3, "{v}");
    assert_eq!(list[0]["backend"], "default");
    assert_eq!(
        list[0]["runwayAsk"],
        json!({"belowHours": 24, "hours": 3.0, "after": HELD})
    );
    assert_eq!(list[1]["backend"], "spare");
    assert!(list[1].get("runwayAsk").is_none(), "{}", list[1]);
    assert_eq!(list[2]["backend"], "idle");
    assert_eq!(
        list[2]["runwayAsk"],
        json!({"belowHours": 24, "hours": 0.0})
    );
}
