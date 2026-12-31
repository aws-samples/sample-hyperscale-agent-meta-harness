//! `ham runs` with run names. The text line keeps every byte it had up to and including `createdAt`, so `cut -d ' ' -f 1` still
//! returns the id; the name follows after two spaces, and the trailers (`ended early`, `needs input`, `probe`) follow the name. A run
//! without a name prints the line it printed before. An escape sequence in a name is removed. `--json` adds `name` and `nameSource` to a
//! run that has them, and the row's `title` (issue 1299), `model`, `lastActivity` and `outcome` when it carries them. The runs come
//! from `GET /v1/runs` as rows; a backend without names sends bare summaries.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, Retry};
use ham::cli::{ExecContext, run_captured};
use ham::http::{ControlPlane, Response, TransportError};
use ham_core::command::parse;
use ham_core::config::Config;
use harness_protocol::api::v1::RunSummary;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ARN: &str = "arn:aws:sts::111122223333:assumed-role/Admin/tester";
const R1: &str = "01M5A00000000000000000R001";
const R2: &str = "01M5A00000000000000000R002";
const R3: &str = "01M5A00000000000000000R003";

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

fn run(id: &str, extra: Value) -> Value {
    let mut v = json!({"runId": id, "status": "complete", "phase": "planning", "target": {"mode": "s3-only"},
        "createdAt": "2026-10-20T12:41:03Z", "ownerPrincipalArn": ARN});
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    v
}

fn named(id: &str, name: &str, source: &str) -> Value {
    run(
        id,
        json!({"title": "Prompt title", "model": "Claude Sonnet 5.5", "lastActivity": "2026-10-20T12:50:00Z",
            "outcome": "Cline reported done", "name": name, "nameSource": source}),
    )
}

struct Printed {
    code: i32,
    out: String,
}

async fn ham_runs(pages: Vec<Value>, extra: &[&str]) -> (Printed, Arc<Scripted>) {
    let plane = Arc::new(Scripted::default());
    *plane.replies.lock().unwrap() = pages.into_iter().map(|b| (200, b)).collect();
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

const TODAY: &str = "complete (planning)  s3-only  2026-10-20T12:41:03Z";

#[tokio::test]
async fn a_run_with_a_name_prints_it_after_the_created_at_and_the_first_field_is_still_the_id() {
    let (p, plane) = ham_runs(
        vec![json!({"runs": [named(R1, "Login redirect loop fix for the OAuth callback", "ai")]})],
        &[],
    )
    .await;
    assert_eq!(p.code, 0);
    assert_eq!(
        p.out,
        format!("{R1}  {TODAY}  Login redirect loop fix for the OAuth callback\n")
    );
    assert_eq!(p.out.split(' ').next().unwrap(), R1);
    assert_eq!(plane.calls.lock().unwrap().clone(), ["/v1/runs"]);
}

#[tokio::test]
async fn a_seed_is_printed_like_a_name_and_a_run_without_a_name_prints_the_line_it_printed_before()
{
    let (p, _) = ham_runs(
        vec![json!({"runs": [
            named(R1, "Fix the login redirect loop", "seed"),
            run(R2, json!({})),
            run(R3, json!({"title": "A title and no name on an older backend"}))
        ]})],
        &[],
    )
    .await;
    let lines: Vec<&str> = p.out.lines().collect();
    assert_eq!(
        lines,
        [
            format!("{R1}  {TODAY}  Fix the login redirect loop"),
            format!("{R2}  {TODAY}"),
            format!("{R3}  {TODAY}"),
        ]
    );
}

#[tokio::test]
async fn the_trailers_follow_the_name() {
    let waiting = json!({"needsInput": {"requestId": "01M5A2R7K3C9XJ4D8E6FQ0WT1N", "reason": "engine_stop",
        "title": "Cline stopped", "expiresAt": "2026-10-20T13:00:00Z"}});
    let mut r1 = named(R1, "Fix the login redirect loop", "ai");
    r1["needsInput"] = waiting["needsInput"].clone();
    let mut r2 = named(R2, "Order list pagination with cursors", "ai");
    r2["kind"] = json!("probe");
    let (p, _) = ham_runs(vec![json!({"runs": [r1, r2]})], &["--probes"]).await;
    let lines: Vec<&str> = p.out.lines().collect();
    assert_eq!(
        lines[0],
        format!("{R1}  {TODAY}  Fix the login redirect loop  needs input: Cline stopped")
    );
    assert_eq!(
        lines[1],
        format!("{R2}  {TODAY}  Order list pagination with cursors  probe")
    );
}

#[tokio::test]
async fn an_escape_sequence_in_a_name_is_removed() {
    let (p, _) = ham_runs(
        vec![json!({"runs": [named(R1, "Fix \u{1b}[31mthe\u{1b}[0m login \u{1b}]52;c;AAAA\u{7}bug", "ai")]})],
        &[],
    )
    .await;
    assert_eq!(p.out, format!("{R1}  {TODAY}  Fix the login bug\n"));
    assert!(!p.out.contains('\u{1b}') && !p.out.contains('\u{7}'));
}

#[tokio::test]
async fn json_adds_name_and_name_source_only_to_a_run_that_has_them() {
    let (p, _) = ham_runs(
        vec![json!({"runs": [
            named(R1, "Login redirect loop fix for the OAuth callback", "ai"),
            run(R2, json!({}))
        ]})],
        &["--json"],
    )
    .await;
    let v: Value = serde_json::from_str(p.out.trim()).unwrap();
    let runs = v["runs"].as_array().unwrap();
    // The keys a summary prints on its own (what the command printed before names).
    let summary_keys = |id: &str| -> Vec<String> {
        let s: RunSummary = serde_json::from_value(run(id, json!({}))).unwrap();
        let mut k: Vec<String> = serde_json::to_value(&s)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        k.sort();
        k
    };
    let keys = |v: &Value| -> Vec<String> {
        let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    };
    assert_eq!(
        runs[0]["name"],
        "Login redirect loop fix for the OAuth callback"
    );
    assert_eq!(runs[0]["nameSource"], "ai");
    let mut want = summary_keys(R1);
    want.extend(
        [
            "name",
            "nameSource",
            "title",
            "model",
            "lastActivity",
            "outcome",
        ]
        .map(str::to_string),
    );
    want.sort();
    assert_eq!(
        keys(&runs[0]),
        want,
        "the summary's members plus the name, its source and the row's title (issue 1299), model, last activity and outcome, nothing else"
    );
    assert_eq!(runs[0]["model"], "Claude Sonnet 5.5");
    assert_eq!(runs[0]["lastActivity"], "2026-10-20T12:50:00Z");
    assert_eq!(runs[0]["outcome"], "Cline reported done");
    assert_eq!(
        runs[0]["title"], "Prompt title",
        "issue 1299: the row's title, the prompt's first line, is a member of `ham runs --json`"
    );
    // A run without a name prints the members it printed before.
    assert_eq!(keys(&runs[1]), summary_keys(R2));
}

#[tokio::test]
async fn a_backend_without_names_sends_bare_summaries_and_ham_prints_today_s_output() {
    let (text, _) = ham_runs(vec![json!({"runs": [run(R1, json!({}))]})], &[]).await;
    assert_eq!(text.out, format!("{R1}  {TODAY}\n"));
    let (json_out, _) = ham_runs(vec![json!({"runs": [run(R1, json!({}))]})], &["--json"]).await;
    let v: Value = serde_json::from_str(json_out.out.trim()).unwrap();
    assert!(v["runs"][0].get("name").is_none() && v["runs"][0].get("nameSource").is_none());
}

#[tokio::test]
async fn every_page_is_read_and_a_name_does_not_cost_a_second_request_per_run() {
    let (p, plane) = ham_runs(
        vec![
            json!({"runs": [named(R1, "First run named here today", "ai")], "nextToken": "t2"}),
            json!({"runs": [run(R2, json!({}))]}),
        ],
        &[],
    )
    .await;
    assert_eq!(p.out.lines().count(), 2);
    let calls = plane.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[1].contains("nextToken=t2"), "{calls:?}");
}

// ---- every page, and a later page that fails -------------------------------------------------------------------------------------------

/// What `ham runs` wrote, with standard error; each reply is scripted with its status.
struct Wrote {
    code: i32,
    out: String,
    err: String,
}

async fn ham_runs_replies(replies: Vec<(u16, Value)>, extra: &[&str]) -> (Wrote, Arc<Scripted>) {
    let plane = Arc::new(Scripted::default());
    *plane.replies.lock().unwrap() = replies.into_iter().collect();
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
        Wrote {
            code: out.code,
            out: out.stdout_text(),
            err: out.stderr_text(),
        },
        plane,
    )
}

/// The id of run `n` of 1,021.
fn nth(n: usize) -> String {
    format!("01M5A0000000000000{n:08}")
}

/// 1,021 runs in eleven pages of 100 (the last holds 21), each with the token of the next.
fn eleven_pages() -> Vec<(u16, Value)> {
    (0..11)
        .map(|p| {
            let rows: Vec<Value> = (p * 100..(p * 100 + 100).min(1021))
                .map(|n| run(&nth(n), json!({})))
                .collect();
            let mut body = json!({"runs": rows});
            if p < 10 {
                body["nextToken"] = json!(format!("t{}", p + 2));
            }
            (200, body)
        })
        .collect()
}

#[tokio::test]
async fn b961_ham_runs_prints_every_run_of_eleven_pages() {
    let want: Vec<String> = (0..1021).map(nth).collect();
    let (p, plane) = ham_runs_replies(eleven_pages(), &[]).await;
    assert_eq!(p.code, 0, "{}", p.err);
    let printed: Vec<&str> = p
        .out
        .lines()
        .map(|l| l.split(' ').next().unwrap())
        .collect();
    assert_eq!(
        printed, want,
        "every run, one line each, in the pages' order"
    );
    let calls = plane.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 11, "{calls:?}");
    for (i, call) in calls.iter().enumerate().skip(1) {
        assert!(call.contains(&format!("nextToken=t{}", i + 1)), "{calls:?}");
    }
    // The JSON form: one line, every run a member.
    let (p, plane) = ham_runs_replies(eleven_pages(), &["--json"]).await;
    assert_eq!(p.code, 0, "{}", p.err);
    assert_eq!(p.out.lines().count(), 1);
    let v: Value = serde_json::from_str(p.out.trim()).unwrap();
    let listed: Vec<&str> = v["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["runId"].as_str().unwrap())
        .collect();
    assert_eq!(listed, want);
    // Issue 864: the eleven pages, then the read of whether the stage updates.
    let calls = plane.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 12, "{calls:?}");
    assert_eq!(calls[11], "/v1/limits?only=throttled");
}

#[tokio::test]
async fn b961_ham_runs_prints_nothing_when_a_later_page_fails() {
    let forms: [&[&str]; 2] = [&[], &["--json"]];
    for extra in forms {
        let mut replies = eleven_pages();
        replies[5] = (500, json!({"code": "internal", "message": "boom"}));
        let (p, plane) = ham_runs_replies(replies, extra).await;
        assert_eq!(p.code, ham_core::exit::ERROR, "{extra:?}");
        // Issue 1367: no run of the pages read so far is printed; under --json the error is one JSON object, the stage's code and status.
        if extra.is_empty() {
            assert_eq!(
                p.out, "",
                "{extra:?}: no run of the pages read so far is printed"
            );
        } else {
            let v: Value =
                serde_json::from_str(p.out.trim()).unwrap_or_else(|_| panic!("{}", p.out));
            assert_eq!(
                p.out.lines().count(),
                1,
                "{extra:?}: no run of the pages read so far is printed: {}",
                p.out
            );
            assert_eq!(
                v,
                json!({"error": {"code": "internal", "message": "boom", "httpStatus": 500}}),
                "{extra:?}"
            );
        }
        assert_eq!(p.err.lines().count(), 1, "{extra:?}: {}", p.err);
        assert!(p.err.starts_with("ham: "), "{extra:?}: {}", p.err);
        assert_eq!(plane.calls.lock().unwrap().len(), 6, "{extra:?}");
    }
}

// ---- the engine of a run in the service's answer -------------------------------------------------------------------------------

/// A service that names the engine of a run that is not on the default engine: the line of `ham runs` is the one it prints for a run
/// without the member, and `--json` carries the member as the service wrote it, for that run only.
#[tokio::test]
async fn b981_ham_runs_prints_the_same_line_for_a_run_that_names_its_engine_and_json_carries_the_member()
 {
    let page =
        || vec![json!({"runs": [run(R1, json!({"engine": "opencode"})), run(R2, json!({}))]})];
    let (text, _) = ham_runs(page(), &[]).await;
    assert_eq!(text.code, 0);
    assert_eq!(text.out, format!("{R1}  {TODAY}\n{R2}  {TODAY}\n"));
    let (json_out, _) = ham_runs(page(), &["--json"]).await;
    let v: Value = serde_json::from_str(json_out.out.trim()).unwrap();
    assert_eq!(v["runs"][0]["engine"], json!("opencode"), "{v}");
    assert!(v["runs"][1].get("engine").is_none(), "{v}");
    // A run without the member prints what it printed before the member existed.
    let (before, _) = ham_runs(vec![json!({"runs": [run(R2, json!({}))]})], &["--json"]).await;
    let w: Value = serde_json::from_str(before.out.trim()).unwrap();
    assert_eq!(v["runs"][1], w["runs"][0]);
}

// Issue 1075: a script reads from the run list how a run ended, without downloading its zip.
#[tokio::test]
async fn i1075_json_carries_the_outcome_label_of_the_row() {
    let label = "Cline stopped: the harness ended the run (Cline made no progress in 20 minutes)";
    let (p, _) = ham_runs(
        vec![json!({"runs": [run(R1, json!({"outcome": label, "lastActivity": "2026-10-20T13:07:40Z"})), run(R2, json!({}))]})],
        &["--json"],
    )
    .await;
    assert_eq!(p.code, 0);
    let v: Value = serde_json::from_str(p.out.trim()).unwrap();
    let runs = v["runs"].as_array().unwrap();
    assert_eq!(runs[0]["outcome"], label);
    assert!(
        runs[1].get("outcome").is_none(),
        "a row without an outcome has no member"
    );
}

// Issue 1077: a script reads from the run list when an ended run's end was recorded.
#[tokio::test]
async fn i1077_json_carries_the_last_activity_of_the_row() {
    let (p, _) = ham_runs(
        vec![json!({"runs": [run(R1, json!({"lastActivity": "2026-10-20T13:07:40Z", "outcome": "Cline reported done"})), run(R2, json!({}))]})],
        &["--json"],
    )
    .await;
    assert_eq!(p.code, 0);
    let v: Value = serde_json::from_str(p.out.trim()).unwrap();
    let runs = v["runs"].as_array().unwrap();
    assert_eq!(runs[0]["lastActivity"], "2026-10-20T13:07:40Z");
    assert_eq!(
        runs[0]["createdAt"], "2026-10-20T12:41:03Z",
        "the start time stays"
    );
    assert!(
        runs[1].get("lastActivity").is_none(),
        "a row without the member has none"
    );
}

// Issue 1080: a script reads from the run list the model a run was started with. Issue 1299: and the title of its prompt.
#[tokio::test]
async fn i1080_json_carries_the_model_of_the_row_and_its_title() {
    let (p, _) = ham_runs(
        vec![json!({"runs": [named(R1, "Login redirect loop fix", "ai"), run(R2, json!({}))]})],
        &["--json"],
    )
    .await;
    assert_eq!(p.code, 0);
    let v: Value = serde_json::from_str(p.out.trim()).unwrap();
    let runs = v["runs"].as_array().unwrap();
    assert_eq!(runs[0]["model"], "Claude Sonnet 5.5");
    assert_eq!(
        runs[0]["title"], "Prompt title",
        "the prompt's first line is a member (issue 1299)"
    );
    assert!(
        runs[1].get("model").is_none(),
        "a row without the member has none"
    );
    assert!(
        runs[1].get("title").is_none(),
        "a row without a title has none"
    );
}

// Issues 1075, 1077 and 1080: the members the row adds are cleaned like every string from the service.
#[tokio::test]
async fn i1075_json_cleans_the_members_the_row_adds_like_every_api_string() {
    let (p, _) = ham_runs(
        vec![json!({"runs": [run(R1, json!({"model": "Claude \u{1b}[31mSonnet\u{1b}[0m 5.5", "outcome": "Cline reported \u{1b}]52;c;AAAA\u{7}done",
            "lastActivity": "2026-10-20T13:07:40Z\u{1b}[2J"}))]})],
        &["--json"],
    )
    .await;
    assert_eq!(p.code, 0);
    assert!(
        !p.out.contains("\\u001b") && !p.out.contains("\\u0007"),
        "{}",
        p.out
    );
    let v: Value = serde_json::from_str(p.out.trim()).unwrap();
    assert_eq!(v["runs"][0]["model"], "Claude Sonnet 5.5");
    assert_eq!(v["runs"][0]["outcome"], "Cline reported done");
    assert_eq!(v["runs"][0]["lastActivity"], "2026-10-20T13:07:40Z");
}
