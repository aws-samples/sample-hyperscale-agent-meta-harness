//! Issue 1335: `ham runs --json` writes the summary as the stage sent it, so an active row carries `usage` with the four counts when the
//! stage sends it (protocol 1.90.0), and a row of a stage that sends none carries none; `ham costs --json` writes `active` of a row as
//! the stage sent it. `ham` keeps nothing of either.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, Retry};
use ham::cli::{ExecContext, run_captured};
use ham::http::{ControlPlane, Response, TransportError};
use ham_core::command::parse;
use ham_core::config::Config;
use harness_protocol::target::E2E_ACCOUNT;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ACTIVE: &str = "01M7Q3K9T2B5C8D1E4F6G0H3J5";
const DONE: &str = "01M7Q3K9T2B5C8D1E4F6G0H3J6";

#[derive(Default)]
struct Scripted {
    replies: Mutex<VecDeque<(u16, Value)>>,
}

impl ControlPlane for Scripted {
    async fn call(
        &self,
        _method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let (status, body) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or((500, json!({"code": "unscripted", "message": path})));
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
        unreachable!("these commands fetch nothing")
    }
}

fn counts() -> Value {
    json!({"inputTokens": 1200, "outputTokens": 3400, "cacheReadInputTokens": 5_600_000, "cacheWriteInputTokens": 78_000})
}

fn run(id: &str, status: &str, extra: Value) -> Value {
    let mut v = json!({"runId": id, "status": status, "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-12T14:57:00Z", "ownerPrincipalArn": format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/Admin/tester")});
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    v
}

/// The JSON `ham <argv>` prints when the stage answers `pages`.
async fn ham_json(pages: Vec<Value>, argv: &[&str]) -> Value {
    let plane = Arc::new(Scripted::default());
    *plane.replies.lock().unwrap() = pages.into_iter().map(|b| (200, b)).collect();
    let api = Api::new(plane.clone()).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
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
    assert_eq!(out.code, 0, "{}", out.stdout_text());
    serde_json::from_str(out.stdout_text().trim()).unwrap()
}

#[tokio::test]
async fn i1335_runs_json_carries_the_usage_of_an_active_row_the_stage_sent() {
    let v = ham_json(
        vec![json!({"runs": [run(ACTIVE, "active", json!({"usage": counts()})), run(DONE, "complete", json!({}))]})],
        &["runs", "--json"],
    )
    .await;
    let rows = v["runs"].as_array().unwrap();
    let active = rows.iter().find(|r| r["runId"] == ACTIVE).unwrap();
    assert_eq!(active["usage"], counts(), "{v}");
    let done = rows.iter().find(|r| r["runId"] == DONE).unwrap();
    assert!(done.get("usage").is_none(), "{v}");
}

#[tokio::test]
async fn i1335_runs_json_of_a_stage_that_sends_no_usage_carries_none() {
    let v = ham_json(
        vec![json!({"runs": [run(ACTIVE, "active", json!({}))]})],
        &["runs", "--json"],
    )
    .await;
    assert!(v["runs"][0].get("usage").is_none(), "{v}");
}

fn total(key: &str, active: bool) -> Value {
    let mut v = json!({"key": key, "usage": counts(), "usd": 31.25, "cacheWriteUsd": 0.98, "cacheReadUsd": 2.8});
    if active {
        v["active"] = json!(true);
    }
    v
}

#[tokio::test]
async fn i1335_costs_json_carries_active_as_the_stage_sent_it() {
    let answer = json!({
        "pricesVersion": "v", "partial": false,
        "byRun": [total(ACTIVE, true), total(DONE, false)],
        "byModel": [total("us.anthropic.claude-opus-5-5", true)],
        "byDay": [total("2026-12-12", true)],
        "ranges": {"byRun": {}, "byModel": {}, "byDay": {}}
    });
    let v = ham_json(vec![answer], &["costs", "--by", "run", "--json"]).await;
    let row = |key: &str| {
        v["byRun"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["key"] == key)
            .unwrap()
            .clone()
    };
    assert_eq!(row(ACTIVE)["active"], true, "{v}");
    assert!(row(DONE).get("active").is_none(), "{v}");
    assert_eq!(v["byModel"][0]["active"], true, "{v}");
    assert_eq!(v["byDay"][0]["active"], true, "{v}");
}
