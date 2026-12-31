//! Issue 864, points 2 and 10, on the command line: `ham runs` and `ham runs --json` against a stand-in stage that answers the list route.
//!
//! * Point 2: a run that goes on without a session that answers says so beside its status on the line, and `ham runs --json` carries
//!   the same as `sessionGap` (`gap`, `words`, and the run's session when the row names it), from the row's own facts (a recorded
//!   cancel, a session the service finds silent). A run whose session answers, and every run that has ended, prints and carries what it
//!   did before: no `sessionGap`, and the line byte for byte.
//! * Point 10: `ham runs --json` gives `"phase": "delivered"` beside `"status": "complete"` for a run that `ham runs` prints as
//!   `complete (delivered)`.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, Retry};
use ham::cli::{ExecContext, run_captured};
use ham::http::{ControlPlane, Response, TransportError};
use ham_core::command::parse;
use ham_core::config::Config;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ARN: &str = "arn:aws:sts::111122223333:assumed-role/Admin/tester";
const R1: &str = "01M5A00000000000000000G001";
const R2: &str = "01M5A00000000000000000G002";
const R3: &str = "01M5A00000000000000000G003";
const R4: &str = "01M5A00000000000000000G004";

/// The stand-in stage: it answers each call with the next page of its script and records the path.
#[derive(Default)]
struct Stage {
    calls: Mutex<Vec<String>>,
    pages: Mutex<VecDeque<Value>>,
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        _method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.calls.lock().unwrap().push(path.to_string());
        let (status, body) = match self.pages.lock().unwrap().pop_front() {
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

fn run(id: &str, status: &str, phase: &str, extra: Value) -> Value {
    let mut v = json!({"runId": id, "status": status, "phase": phase, "target": {"mode": "s3-only"},
        "createdAt": "2026-11-14T07:00:00Z", "ownerPrincipalArn": ARN});
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    v
}

/// `ham runs <extra>` against a stage whose list route answers `rows`: the exit code, standard output and the paths it asked for.
async fn ham_runs(rows: Vec<Value>, extra: &[&str]) -> (i32, String, Vec<String>) {
    let stage = Arc::new(Stage::default());
    stage.pages.lock().unwrap().push_back(json!({"runs": rows}));
    let api = Api::new(stage.clone()).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    let mut argv = vec!["runs".to_string(), "--no-runway".to_string()];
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
    let calls = stage.calls.lock().unwrap().clone();
    (out.code, out.stdout_text(), calls)
}

/// A silent run, a run whose cancel is recorded, a run whose session answers and a run that delivered.
fn listing() -> Vec<Value> {
    vec![
        run(
            R1,
            "active",
            "green",
            json!({"session": 2, "sessionSilentSince": "2026-11-14T07:05:22Z"}),
        ),
        run(
            R2,
            "active",
            "green",
            json!({"session": 1, "cancelRequestedAt": "2026-11-14T07:06:40Z"}),
        ),
        run(R3, "active", "green", json!({"session": 1})),
        run(
            R4,
            "complete",
            "delivering",
            json!({"session": 1, "sessionSilentSince": "2026-11-14T07:05:22Z", "cancelRequestedAt": "2026-11-14T07:06:40Z"}),
        ),
    ]
}

/// The JSON object of `id` among the runs of one `ham runs --json` answer.
fn of<'a>(runs: &'a [Value], id: &str) -> &'a Value {
    runs.iter().find(|r| r["runId"] == json!(id)).unwrap()
}

#[tokio::test]
async fn i864_ham_runs_json_says_the_gap_of_a_run_without_a_session_that_answers() {
    let (code, out, calls) = ham_runs(listing(), &["--json"]).await;
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        calls,
        ["/v1/runs?messages=1", "/v1/limits?only=throttled"],
        "one read of the list, one of whether the stage updates, and no read of any run's events"
    );
    let v: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    let runs = v["runs"].as_array().unwrap();
    assert_eq!(
        of(runs, R1)["sessionGap"],
        json!({"gap": "silent", "words": "session silent since 07:05 UTC", "session": 2}),
        "{}",
        of(runs, R1)
    );
    assert_eq!(
        of(runs, R2)["sessionGap"],
        json!({"gap": "cancelling", "words": "cancel recorded", "session": 1}),
        "{}",
        of(runs, R2)
    );
    // The status stays the service's word: the gap is beside it, never in place of it.
    assert_eq!(of(runs, R1)["status"], json!("active"));
    // The members the service sent stay as sent.
    assert_eq!(
        of(runs, R1)["sessionSilentSince"],
        json!("2026-11-14T07:05:22Z")
    );
    assert_eq!(
        of(runs, R2)["cancelRequestedAt"],
        json!("2026-11-14T07:06:40Z")
    );
}

/// Guard, green on the base too: a run whose session answers and a run that ended carry no gap and print the line they printed.
#[tokio::test]
async fn i864_a_run_with_a_session_and_an_ended_run_show_as_before() {
    let (code, out, _) = ham_runs(listing(), &["--json"]).await;
    assert_eq!(code, 0, "{out}");
    let v: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    let runs = v["runs"].as_array().unwrap();
    for id in [R3, R4] {
        assert!(of(runs, id).get("sessionGap").is_none(), "{}", of(runs, id));
    }
    let (code, out, _) = ham_runs(listing(), &[]).await;
    assert_eq!(code, 0, "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[2],
        format!("{R3}  active (green)  s3-only  2026-11-14T07:00:00Z")
    );
    assert_eq!(
        lines[3],
        format!("{R4}  complete (delivered)  s3-only  2026-11-14T07:00:00Z")
    );
}

/// The line of a run without a session that answers says so beside its status (the service's facts; the words of the base).
#[tokio::test]
async fn i864_ham_runs_says_the_gap_beside_the_status() {
    let (code, out, _) = ham_runs(listing(), &[]).await;
    assert_eq!(code, 0, "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[0],
        format!(
            "{R1}  active (green) \u{b7} session silent since 07:05 UTC  s3-only  2026-11-14T07:00:00Z"
        )
    );
    assert_eq!(
        lines[1],
        format!("{R2}  active (green) \u{b7} cancel recorded  s3-only  2026-11-14T07:00:00Z")
    );
}

/// Point 10, guard: `ham runs --json` writes `delivered` beside `complete` for the run the line prints as `complete (delivered)`.
#[tokio::test]
async fn i864_ham_runs_json_gives_delivered_beside_complete() {
    let rows = vec![run(R4, "complete", "delivering", json!({}))];
    let (code, out, _) = ham_runs(rows.clone(), &["--json"]).await;
    assert_eq!(code, 0, "{out}");
    let v: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(v["runs"][0]["status"], json!("complete"));
    assert_eq!(v["runs"][0]["phase"], json!("delivered"), "{v}");
    let (_, line, _) = ham_runs(rows, &[]).await;
    assert!(line.contains("complete (delivered)"), "{line}");
}
