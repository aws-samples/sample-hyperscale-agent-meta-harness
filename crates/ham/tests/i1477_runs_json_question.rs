//! Issue 1477: `ham runs --json` shows a run's open question plainly. A row whose summary carries `needsInput` keeps `requestId` and
//! `expiresAt` as the service sent them, writes `title` and `reason` through `sanitize_line`, and adds `askedAt`, the time of the
//! question's request id (a ULID: the question's event id) as `YYYY-MM-DDTHH:MM:SSZ`; a request id that is no ULID gives no `askedAt`.
//! A row without a question has no `needsInput` member, and a later read whose row no longer carries it shows none. The plain `ham runs`
//! line is the one it was. Each test runs the real `ham runs` command against a scripted stage and parses what it printed.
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
const R1: &str = "01M5A00000000000000000R001";
const R2: &str = "01M5A00000000000000000R002";
/// The fixture's request id; its first ten characters are 2026-10-19T12:38:59Z.
const REQ: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
const ASKED: &str = "2026-10-19T12:38:59Z";
const EXPIRES: &str = "2026-10-20T13:00:00Z";

#[derive(Default)]
struct Scripted {
    calls: Mutex<Vec<String>>,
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
        self.calls.lock().unwrap().push(path.to_string());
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
        unreachable!("ham runs fetches nothing")
    }
}

/// An active run of the caller, with the members of `extra`.
fn run(id: &str, extra: Value) -> Value {
    let mut v = json!({"runId": id, "status": "active", "phase": "planning", "target": {"mode": "s3-only"},
        "createdAt": "2026-10-20T12:41:03Z", "ownerPrincipalArn": ARN});
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    v
}

/// A run that waits for an answer to a decision question.
fn waiting(id: &str, request: &str, title: &str, expires: Option<&str>) -> Value {
    let mut brief = json!({"requestId": request, "reason": "decision", "title": title});
    if let Some(at) = expires {
        brief["expiresAt"] = json!(at);
    }
    run(id, json!({"needsInput": brief}))
}

struct Printed {
    code: i32,
    out: String,
}

/// `ham runs <extra>` against a stage that answers `/v1/runs` with `page`.
async fn ham_runs(page: Value, extra: &[&str]) -> (Printed, Arc<Scripted>) {
    let plane = Arc::new(Scripted::default());
    plane.replies.lock().unwrap().push_back((200, page));
    let api = Api::new(plane.clone()).with_retry(Retry {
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
    (
        Printed {
            code: out.code,
            out: out.stdout_text(),
        },
        plane,
    )
}

/// The rows of `ham runs --json` for `page`.
async fn json_rows(page: Value) -> Vec<Value> {
    let (p, plane) = ham_runs(page, &["--json"]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    let calls = plane.calls.lock().unwrap().clone();
    // Issue 864: the read of whether the stage updates follows the list.
    assert_eq!(calls[1..], ["/v1/limits?only=throttled"], "{calls:?}");
    assert!(
        calls[0] == "/v1/runs" || calls[0].starts_with("/v1/runs?"),
        "one read of the list: {calls:?}"
    );
    let v: Value = serde_json::from_str(p.out.trim()).unwrap();
    v["runs"].as_array().unwrap().clone()
}

#[tokio::test]
async fn i1477_a_waiting_row_carries_the_question_with_the_time_it_was_asked() {
    let rows = json_rows(json!({"runs": [
        waiting(R1, REQ, "Cline asks you to choose", Some(EXPIRES)),
        run(R2, json!({}))
    ]}))
    .await;
    assert_eq!(
        rows[0]["needsInput"],
        json!({"requestId": REQ, "reason": "decision", "title": "Cline asks you to choose",
            "expiresAt": EXPIRES, "askedAt": ASKED}),
        "TRIGGER: {}",
        rows[0]
    );
    assert!(
        rows[1].get("needsInput").is_none(),
        "a row without a question has no member, not null: {}",
        rows[1]
    );
    assert!(
        rows[0].get("question").is_none(),
        "the question is `needsInput`: {}",
        rows[0]
    );
}

#[tokio::test]
async fn i1477_the_title_and_the_reason_come_out_clean() {
    let mut row = waiting(
        R1,
        REQ,
        "Cline asks \u{1b}[31myou\u{1b}[0m to \u{1b}]52;c;AAAA\u{7}choose\u{1b}[2J",
        Some(EXPIRES),
    );
    row["needsInput"]["reason"] = json!("decision\u{1b}[2J");
    let (p, _) = ham_runs(json!({"runs": [row]}), &["--json"]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    assert!(
        !p.out.contains("\\u001b") && !p.out.contains("\\u0007"),
        "TRIGGER: {}",
        p.out
    );
    let v: Value = serde_json::from_str(p.out.trim()).unwrap();
    let n = &v["runs"][0]["needsInput"];
    assert_eq!(n["title"], "Cline asks you to choose", "{n}");
    assert_eq!(n["reason"], "decision", "{n}");
    assert_eq!(n["requestId"], REQ, "{n}");
    assert_eq!(n["expiresAt"], EXPIRES, "{n}");
    assert_eq!(n["askedAt"], ASKED, "{n}");
}

#[tokio::test]
async fn i1477_a_request_id_that_is_no_ulid_gives_no_asked_at_and_keeps_the_rest() {
    let rows = json_rows(json!({"runs": [
        waiting(R1, "request-7", "Cline asks you to choose", Some(EXPIRES)),
        // Lower case and too long are no canonical ULID either.
        waiting(R2, "01m5a2r7k3c9xj4d8e6fq0wt1nx", "Cline stopped", Some(EXPIRES))
    ]}))
    .await;
    assert_eq!(
        rows[0]["needsInput"],
        json!({"requestId": "request-7", "reason": "decision", "title": "Cline asks you to choose", "expiresAt": EXPIRES}),
        "{}",
        rows[0]
    );
    assert_eq!(
        rows[1]["needsInput"]["requestId"],
        "01m5a2r7k3c9xj4d8e6fq0wt1nx"
    );
    assert_eq!(rows[1]["needsInput"]["expiresAt"], EXPIRES);
    assert!(
        rows[1]["needsInput"].get("askedAt").is_none(),
        "{}",
        rows[1]
    );
}

#[tokio::test]
async fn i1477_a_question_without_a_deadline_has_no_expires_at() {
    let rows =
        json_rows(json!({"runs": [waiting(R1, REQ, "Cline asks you to choose", None)]})).await;
    let n = rows[0]["needsInput"].as_object().unwrap();
    assert!(!n.contains_key("expiresAt"), "{n:?}");
    assert_eq!(n.get("askedAt"), Some(&json!(ASKED)), "TRIGGER: {n:?}");
}

#[tokio::test]
async fn i1477_a_later_read_without_the_question_shows_none() {
    let first =
        json_rows(json!({"runs": [waiting(R1, REQ, "Cline asks you to choose", Some(EXPIRES))]}))
            .await;
    assert_eq!(
        first[0]["needsInput"]["askedAt"], ASKED,
        "TRIGGER: {}",
        first[0]
    );
    // The service has recorded the answer, the close or the end of the window: its row no longer carries the member.
    let second = json_rows(json!({"runs": [run(R1, json!({}))]})).await;
    assert!(second[0].get("needsInput").is_none(), "{}", second[0]);
}

#[tokio::test]
async fn i1477_the_plain_line_of_a_waiting_row_is_unchanged() {
    let (p, _) = ham_runs(
        json!({"runs": [
            waiting(R1, REQ, "Cline asks \u{1b}[31myou\u{1b}[0m to choose", Some(EXPIRES)),
            run(R2, json!({}))
        ]}),
        &[],
    )
    .await;
    assert_eq!(p.code, 0, "{}", p.out);
    assert_eq!(
        p.out,
        format!(
            "{R1}  active (planning)  s3-only  2026-10-20T12:41:03Z  needs input: Cline asks you to choose\n\
             {R2}  active (planning)  s3-only  2026-10-20T12:41:03Z\n"
        )
    );
}

/// Review of issue 1477: a canonical ULID can hold a time after the year 9999, which has no `YYYY-MM-DDTHH:MM:SSZ` form; such a question gets
/// no `askedAt` and keeps the rest.
#[tokio::test]
async fn i1477_a_ulid_past_the_year_9999_gives_no_asked_at() {
    let far = "7ZZZZZZZZZ9XJ4D8E6FQ0WT1NA";
    assert!(harness_protocol::common::is_ulid(far));
    let rows =
        json_rows(json!({"runs": [waiting(R1, far, "Cline asks you to choose", Some(EXPIRES))]}))
            .await;
    assert_eq!(
        rows[0]["needsInput"],
        json!({"requestId": far, "reason": "decision", "title": "Cline asks you to choose", "expiresAt": EXPIRES}),
        "TRIGGER: {}",
        rows[0]
    );
}
