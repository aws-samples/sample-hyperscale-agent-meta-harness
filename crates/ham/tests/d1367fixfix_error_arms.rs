//! Each case asserts the exit code, the standard-error line and the one object on standard output: the stage's code and status for a refusal
//! (`JsonError::refused`, `refused_as`), `usage` with exit 2 for a usage error, `error` without `httpStatus` when no stage refused. Nothing
//! leaves the process.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, Retry};
use ham::cli::{ExecContext, execute};
use ham::http::{ControlPlane, Response, TransportError};
use ham::output::{CmdOutput, Output};
use ham_core::command::{Command, Invocation, parse};
use ham_core::config::Config;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const RUN: &str = "01K6A0000000000000000000D1";

/// One answer: method, path prefix, status and body.
type Rule = (&'static str, String, u16, Value);

/// A stage scripted by route: the first rule whose method and path prefix match answers; any other call is a 500 `unscripted`.
struct Scripted {
    rules: Vec<Rule>,
    calls: Mutex<Vec<String>>,
}

impl ControlPlane for Scripted {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.calls.lock().unwrap().push(format!("{method} {path}"));
        let (status, body) = self
            .rules
            .iter()
            .find(|(m, p, _, _)| *m == method && path.starts_with(p.as_str()))
            .map_or_else(
                || (500, json!({"code": "unscripted", "message": path})),
                |(_, _, s, b)| (*s, b.clone()),
            );
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body: body.to_string().into_bytes(),
        })
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("no object here".into()))
    }
}

fn refusal(code: &str, message: &str) -> Value {
    json!({"code": code, "message": message})
}

fn stage(rules: Vec<Rule>) -> Api<Scripted> {
    Api::new(Arc::new(Scripted {
        rules,
        calls: Mutex::new(Vec::new()),
    }))
    .with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    })
}

/// `inv` run as the chat box runs a typed line, with `downloads` as the download folder.
async fn run_in(api: &Api<Scripted>, inv: &Invocation, downloads: &Path) -> CmdOutput {
    let cfg = Config::default();
    let env = |_: &str| None;
    let out = Output::capture();
    let code = execute(
        inv,
        &ExecContext {
            api,
            cfg: &cfg,
            downloads,
            chunk: 1 << 20,
            env: &env,
            stdin: None,
        },
        &out,
    )
    .await;
    out.finish(code)
}

async fn run(api: &Api<Scripted>, line: &[&str]) -> CmdOutput {
    run_in(api, &parse(line).unwrap(), &std::env::temp_dir()).await
}

/// The one object on standard output, and its `error` member.
fn error_object(o: &CmdOutput) -> Value {
    let out = o.stdout_text();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 1, "one line on stdout: {o:?}");
    let v: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(
        v.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["error"],
        "{o:?}"
    );
    v["error"].clone()
}

/// A refusal of the stage: exit 1, the stage's code and status, `message` the stage's own message alone (no `HTTP <n>:`, no `(code)`), and
/// the stderr line of before, `ham: ` and `words`, which holds that message.
fn assert_refused(o: &CmdOutput, code: &str, status: u16, words: &str) {
    assert_eq!(o.code, 1, "{o:?}");
    let e = error_object(o);
    assert_eq!(e["code"], code, "{o:?}");
    assert_eq!(e["httpStatus"], status, "{o:?}");
    let message = e["message"].as_str().unwrap();
    assert!(
        !message.contains("HTTP ") && !message.contains(&format!("({code})")),
        "{message}"
    );
    assert_eq!(o.stderr_text(), format!("ham: {words}\n"), "{o:?}");
    assert!(words.contains(message), "{message:?} in {words:?}");
}

/// A refusal that `ham` says in a sentence of its own (`refused_as`): the stage's code and status, and `message` the whole stderr line
/// without `ham: `.
fn assert_refused_as(o: &CmdOutput, code: &str, status: u16, words: &str) {
    assert_eq!(o.code, 1, "{o:?}");
    let e = error_object(o);
    assert_eq!(e["code"], code, "{o:?}");
    assert_eq!(e["httpStatus"], status, "{o:?}");
    assert_eq!(e["message"], words, "{o:?}");
    assert_eq!(o.stderr_text(), format!("ham: {words}\n"), "{o:?}");
}

/// The same line without `--json`: the same exit code and stderr, nothing on stdout.
async fn same_without_json(api: &Api<Scripted>, line: &[&str], with: &CmdOutput) {
    let without = run(api, line).await;
    assert_eq!(without.code, with.code, "{without:?}");
    assert_eq!(without.stderr_text(), with.stderr_text(), "{without:?}");
    assert_eq!(without.stdout_text(), "", "{without:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1367fixfix_a_refused_tag_edit_keeps_the_stages_code_in_the_clients_sentence() {
    // A refusal of the edit route that is neither a stage without the route (404) nor a run on no backend: `refused_as`.
    let rules = vec![(
        "POST",
        "/v1/tags/edit".to_string(),
        400,
        refusal("bad-request", "the edit holds a tag the stage refuses"),
    )];
    let o = run(&stage(rules.clone()), &["tag", RUN, "topic:x", "--json"]).await;
    assert_refused_as(
        &o,
        "bad-request",
        400,
        &format!("tag {RUN}: HTTP 400: the edit holds a tag the stage refuses (bad-request)"),
    );
    same_without_json(&stage(rules), &["tag", RUN, "topic:x"], &o).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1367fixfix_a_tag_edit_that_conflicts_is_its_result_line_alone() {
    let api = stage(vec![(
        "POST",
        "/v1/tags/edit".into(),
        200,
        json!({"results": [{"runId": RUN, "status": "conflict", "tags": []}]}),
    )]);
    let o = run(&api, &["tag", RUN, "topic:x", "--json"]).await;
    assert_eq!(o.code, 1, "{o:?}");
    // The answer is the result line with its status; no error object follows it.
    let out = o.stdout_text();
    let lines: Vec<Value> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 1, "{o:?}");
    assert_eq!(lines[0]["status"], "conflict", "{o:?}");
    assert!(lines[0].get("error").is_none(), "{o:?}");
    assert_eq!(
        o.stderr_text(),
        format!("ham: tag {RUN}: the tags changed while the edit was sent: try again\n")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1367fixfix_a_refused_read_of_costs_or_decisions_carries_the_stages_code() {
    for (line, path) in [
        (["costs", "--json"], "/v1/costs"),
        (["decisions", "--json"], "/v1/decisions"),
    ] {
        let rules = vec![(
            "GET",
            path.to_string(),
            409,
            refusal("conflict", "the totals are being written; try again"),
        )];
        let o = run(&stage(rules.clone()), &line).await;
        assert_refused(
            &o,
            "conflict",
            409,
            &format!("GET {path}: HTTP 409: the totals are being written; try again (conflict)"),
        );
        same_without_json(&stage(rules), &line[..1], &o).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1367fixfix_a_decisions_file_that_cannot_be_written_is_code_error() {
    let rules = vec![(
        "GET",
        "/v1/decisions".to_string(),
        200,
        json!({"decisions": []}),
    )];
    // A folder that is never made: the name holds the clock, so no earlier process left it (issue 1022).
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let file = std::env::temp_dir()
        .join(format!(
            "d1367fixfix-no-such-dir-{}-{nanos}",
            std::process::id()
        ))
        .join("decisions.md");
    assert!(!file.parent().unwrap().exists());
    let file = file.to_str().unwrap();
    let o = run(
        &stage(rules.clone()),
        &["decisions", "--download", file, "--json"],
    )
    .await;
    assert_eq!(o.code, 1, "{o:?}");
    let e = error_object(&o);
    assert_eq!(e["code"], "error", "{o:?}");
    assert!(e.get("httpStatus").is_none(), "no stage refused it: {o:?}");
    let message = e["message"].as_str().unwrap();
    assert!(message.starts_with(&format!("{file}: ")), "{message}");
    assert_eq!(o.stderr_text(), format!("ham: {message}\n"), "{o:?}");
    same_without_json(&stage(rules), &["decisions", "--download", file], &o).await;
}

/// The artifact list of a run with one zip, as the stage answers it.
fn one_zip() -> Value {
    json!({"artifacts": [{"artifactId": "zip-1", "kind": "zip", "s3Uri": "s3://b/k.zip", "sha256": "0".repeat(64), "sizeBytes": 3}]})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1367fixfix_a_refused_read_of_pr_messages_models_or_link_carries_the_stages_code() {
    let artifacts = format!("/v1/runs/{RUN}/artifacts");
    let internal = refusal("internal", "the store could not be read");
    let said = "HTTP 500: the store could not be read (internal)";
    let cases: Vec<(Vec<&str>, Vec<Rule>, String)> = vec![
        (
            vec!["pr", RUN, "--json"],
            vec![(
                "GET",
                format!("/v1/runs/{RUN}/events"),
                500,
                internal.clone(),
            )],
            format!("reading events: {said}"),
        ),
        (
            vec!["say", RUN, "--status", "--json"],
            vec![(
                "GET",
                format!("/v1/runs/{RUN}/messages"),
                500,
                internal.clone(),
            )],
            format!("reading the messages of run {RUN}: {said}"),
        ),
        (
            vec!["models", "--server", "--json"],
            vec![(
                "GET",
                "/v1/direct/models".to_string(),
                500,
                internal.clone(),
            )],
            format!("GET /v1/direct/models: {said}"),
        ),
        (
            vec!["link", RUN, "--json"],
            vec![
                (
                    "POST",
                    format!("{artifacts}/zip-1/download-url"),
                    500,
                    internal.clone(),
                ),
                ("GET", artifacts.clone(), 200, one_zip()),
            ],
            said.to_string(),
        ),
    ];
    for (line, rules, words) in cases {
        let o = run(&stage(rules.clone()), &line).await;
        assert_refused(&o, "internal", 500, &words);
        let plain: Vec<&str> = line.iter().copied().filter(|w| *w != "--json").collect();
        same_without_json(&stage(rules), &plain, &o).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1367fixfix_a_push_url_the_push_refuses_is_a_usage_error() {
    // The parser refuses such a URL first; a `Command::Push` built in place reaches the check of `push_run` itself.
    let api = stage(vec![]);
    for json in [true, false] {
        let inv = Invocation {
            json,
            command: Command::Push {
                run_id: RUN.into(),
                url: "https://example.invalid/my repo.git".into(),
                branch: None,
            },
        };
        let o = run_in(&api, &inv, &std::env::temp_dir()).await;
        assert_eq!(o.code, 2, "{o:?}");
        let stderr = o.stderr_text();
        assert!(
            stderr.starts_with("usage: ham push: the git URL has a space"),
            "{stderr}"
        );
        if json {
            let e = error_object(&o);
            assert_eq!(e["code"], "usage", "{o:?}");
            assert!(e.get("httpStatus").is_none(), "{o:?}");
            assert_eq!(
                stderr,
                format!("usage: {}\n", e["message"].as_str().unwrap())
            );
        } else {
            assert_eq!(o.stdout_text(), "", "{o:?}");
        }
    }
    assert!(
        api.plane().calls.lock().unwrap().is_empty(),
        "nothing was asked of the stage"
    );
}
