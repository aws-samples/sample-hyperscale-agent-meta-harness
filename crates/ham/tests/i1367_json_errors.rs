//! Issue 1367: under `--json`, every error `ham` ends with exit 1 or 2 also prints one JSON object on standard output,
//! `{"error":{"code":...,"message":...,"httpStatus":...}}`, so a script reads why a command failed without parsing the English line.
//! `code` is the stage's own code for a refused call (`not-found` for an unknown run), `usage` for a usage error (exit 2) and `error` when no
//! stage answered (no stage URL, a closed port); `httpStatus` is there only when a stage answered. Standard error and the exit codes stay as
//! they were, and without `--json` nothing is printed on standard output. The compiled `ham` runs against the local stand-in stage
//! (`support::Fake`, the real control-api handler) or against no stage at all; the chat box's runner (`run_captured`) prints the same line.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::stages;
#[allow(unused_imports)]
use crate::support;

use ham::api::Api;
use ham::cli::{ExecContext, run_captured};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham_core::command::parse;
use ham_core::config::{Config, parse_config};
use serde_json::Value;
use std::sync::Arc;
use support::{Fake, REGION, creds};

/// The run id of the issue's report: a run the stage does not hold for this caller.
const UNKNOWN: &str = "01M9NQ263GZ7QFF6V3CZ8NCE5X";

/// What one call of the compiled `ham` printed.
struct Said {
    code: i32,
    out: String,
    err: String,
}

impl std::fmt::Display for Said {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "exit {}\n--- stdout\n{}--- stderr\n{}",
            self.code, self.out, self.err
        )
    }
}

async fn shell(h: &home::Home, args: &[&str]) -> Said {
    let o = home::ham(h, args).await;
    Said {
        code: o.status.code().unwrap_or(-1),
        out: home::text(&o.stdout),
        err: home::text(&o.stderr),
    }
}

async fn bare(h: &std::path::Path, args: &[&str]) -> Said {
    let r = stages::ham(h, args).await;
    Said {
        code: r.code,
        out: r.out,
        err: r.err,
    }
}

/// The one JSON object standard output holds, and its `error` member. Fails when stdout is not exactly one line of one object.
fn error_object(s: &Said) -> Value {
    let lines: Vec<&str> = s.out.lines().collect();
    assert_eq!(lines.len(), 1, "one line on stdout\n{s}");
    let v: Value = serde_json::from_str(lines[0]).unwrap_or_else(|e| panic!("{e}\n{s}"));
    let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["error"], "one member, error\n{s}");
    v["error"].clone()
}

/// The `--json` call and the same call without `--json`: the same exit code and the same standard error, and nothing on standard output
/// without the flag.
fn same_stderr_without_json(with: &Said, without: &Said) {
    assert_eq!(with.code, without.code, "{with}\n{without}");
    assert_eq!(with.err, without.err, "stderr as before\n{with}\n{without}");
    assert_eq!(
        without.out, "",
        "nothing on stdout without --json\n{without}"
    );
}

/// The object of a refusal of the stage: its code, its status and its message alone (no `HTTP 404:` and no `(code)`), and the stderr
/// line of before, which carries the same message.
fn assert_refused(s: &Said, code: &str, status: u64, stderr_prefix: &str) {
    assert_eq!(s.code, 1, "{s}");
    let e = error_object(s);
    assert_eq!(e["code"], code, "{s}");
    assert_eq!(e["httpStatus"], status, "{s}");
    let message = e["message"].as_str().unwrap();
    assert!(message.contains(UNKNOWN), "the message names the run\n{s}");
    assert!(!message.contains("HTTP"), "{s}");
    assert!(!message.contains(&format!("({code})")), "{s}");
    assert_eq!(
        s.err,
        format!("ham: {stderr_prefix}HTTP {status}: {message} ({code})\n"),
        "{s}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1367_watch_once_json_of_an_unknown_run_prints_one_not_found_object() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1367-once");
    let with = shell(&h, &["watch", UNKNOWN, "--once", "--json"]).await;
    assert_refused(&with, "not-found", 404, "");
    let without = shell(&h, &["watch", UNKNOWN, "--once"]).await;
    same_stderr_without_json(&with, &without);
}

/// Issues 1364 and 1367: `ham watch <runId> --events --json` of an unknown run prints the same one `not-found` object as `--once --json`,
/// with exit 1; text mode keeps its standard-error line and prints nothing on standard output.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1367_watch_events_json_of_an_unknown_run_prints_one_not_found_object() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1367-events");
    let with = shell(&h, &["watch", UNKNOWN, "--events", "--json"]).await;
    assert_refused(&with, "not-found", 404, "");
    let without = shell(&h, &["watch", UNKNOWN, "--events"]).await;
    same_stderr_without_json(&with, &without);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1367_followed_watch_json_of_an_unknown_run_ends_with_the_not_found_object() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1367-follow");
    let with = shell(&h, &["watch", UNKNOWN, "--json"]).await;
    assert_refused(&with, "not-found", 404, "");
    let without = shell(&h, &["watch", UNKNOWN, "--no-download"]).await;
    assert_eq!(without.out, "", "{without}");
    assert_eq!(with.err, without.err, "{with}\n{without}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1367_a_refused_cancel_carries_the_stages_code_and_status() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1367-cancel");
    let with = shell(&h, &["cancel", UNKNOWN, "--json"]).await;
    assert_refused(&with, "not-found", 404, &format!("cancel {UNKNOWN}: "));
    let without = shell(&h, &["cancel", UNKNOWN]).await;
    same_stderr_without_json(&with, &without);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1367_no_stage_url_gives_code_error_without_http_status() {
    let h = stages::home("i1367-no-url", "region = \"us-east-1\"\n");
    let with = bare(&h, &["watch", UNKNOWN, "--once", "--json"]).await;
    assert_eq!(with.code, 1, "{with}");
    let e = error_object(&with);
    assert_eq!(e["code"], "error", "{with}");
    assert!(e.get("httpStatus").is_none(), "no stage answered\n{with}");
    let message = e["message"].as_str().unwrap();
    assert!(message.starts_with("No stage URL is set."), "{with}");
    assert_eq!(with.err, format!("ham: {message}\n"), "{with}");
    let without = bare(&h, &["watch", UNKNOWN, "--once"]).await;
    same_stderr_without_json(&with, &without);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1367_a_closed_port_gives_code_error_without_http_status() {
    let endpoint = stages::closed_port().await;
    let h = stages::home("i1367-closed", &stages::one(&endpoint));
    let with = bare(&h, &["watch", UNKNOWN, "--once", "--json"]).await;
    assert_eq!(with.code, 1, "{with}");
    let e = error_object(&with);
    assert_eq!(e["code"], "error", "{with}");
    assert!(e.get("httpStatus").is_none(), "no stage answered\n{with}");
    assert_eq!(
        with.err,
        format!("ham: {}\n", e["message"].as_str().unwrap()),
        "{with}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1367_a_parse_error_gives_code_usage_and_exit_2() {
    let h = stages::home("i1367-parse", "region = \"us-east-1\"\n");
    for (args, words) in [
        (
            vec!["watch", "--no-such-option", "--json"],
            "unknown option \"--no-such-option\" for ham watch",
        ),
        (
            // The words of this base for a word that is no command (the issue's v5.54 said "a new run takes one prompt; quote it").
            vec!["status", UNKNOWN, "--json"],
            "no command \"status\"; closest: runs, watch",
        ),
    ] {
        let with = bare(&h, &args).await;
        assert_eq!(with.code, 2, "{args:?}\n{with}");
        let e = error_object(&with);
        assert_eq!(e["code"], "usage", "{args:?}\n{with}");
        assert!(e.get("httpStatus").is_none(), "{with}");
        let message = e["message"].as_str().unwrap();
        assert!(message.contains(words), "{args:?}\n{with}");
        assert_eq!(with.err, format!("usage: {message}\n"), "{with}");
        let plain: Vec<&str> = args.iter().copied().filter(|a| *a != "--json").collect();
        let without = bare(&h, &plain).await;
        same_stderr_without_json(&with, &without);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1367_help_of_a_word_that_is_no_command_gives_code_usage_and_exit_2() {
    let h = stages::home("i1367-help", "region = \"us-east-1\"\n");
    let with = bare(&h, &["help", "no-such-word", "--json"]).await;
    assert_eq!(with.code, 2, "{with}");
    let e = error_object(&with);
    assert_eq!(e["code"], "usage", "{with}");
    assert!(e.get("httpStatus").is_none(), "{with}");
    assert_eq!(
        with.err,
        format!("usage: {}\n", e["message"].as_str().unwrap()),
        "{with}"
    );
    let without = bare(&h, &["help", "no-such-word"]).await;
    same_stderr_without_json(&with, &without);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1367_the_chat_boxs_runner_prints_the_shells_error_line() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1367-box");
    let shell_said = shell(&h, &["link", UNKNOWN, "--json"]).await;
    assert_refused(&shell_said, "not-found", 404, "");

    let cfg: Config =
        parse_config(&std::fs::read_to_string(h.config.join("ham/config.toml")).unwrap()).unwrap();
    let api = Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ));
    let env = |_: &str| None;
    let inv = parse(&["link", UNKNOWN, "--json"]).unwrap();
    let boxed = run_captured(
        &inv,
        &ExecContext {
            api: &api,
            cfg: &cfg,
            downloads: &h.downloads,
            chunk: 16 << 20,
            env: &env,
            stdin: None,
        },
    )
    .await;
    assert_eq!(boxed.code, 1, "{boxed:?}");
    // Issue 1485: standard output is JSON by the command's contract (`--json`), so it is compared as a parsed value; standard error
    // and the exit code stay byte for byte.
    support::assert_same_json_doc(
        &boxed.stdout_text(),
        &shell_said.out,
        &format!("link --json in the chat box and in the shell: {boxed:?}"),
    );
    assert_eq!(boxed.stderr_text(), shell_said.err, "{boxed:?}");
}

/// Review of issue 1367: `ham pull <runId> --snapshot --json` of a run the stage does not hold prints the object with the stage's code and status.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1367_pull_snapshot_json_of_an_unknown_run_prints_the_not_found_object() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1367-snapshot");
    let with = shell(&h, &["pull", UNKNOWN, "--snapshot", "--json"]).await;
    assert_eq!(with.code, 1, "{with}");
    let e = error_object(&with);
    assert_eq!(e["code"], "not-found", "{with}");
    assert_eq!(e["httpStatus"], 404, "{with}");
    let without = shell(&h, &["pull", UNKNOWN, "--snapshot"]).await;
    same_stderr_without_json(&with, &without);
}

/// Review of issue 1367: `ham decisions --json` with two backends, neither of which answers, prints no list, so its error is the object.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1367_decisions_json_with_no_backend_read_prints_one_error_object() {
    let (a, b) = (stages::closed_port().await, stages::closed_port().await);
    let h = stages::home("i1367-decisions", &stages::two(&a, &b));
    let with = bare(&h, &["decisions", "--json"]).await;
    assert_eq!(with.code, 1, "{with}");
    let e = error_object(&with);
    assert_eq!(e["code"], "error", "{with}");
    assert!(e.get("httpStatus").is_none(), "no stage answered\n{with}");
    for alias in ["work", "spare"] {
        assert!(
            e["message"]
                .as_str()
                .unwrap()
                .contains(&format!("{alias}: its decisions could not be read: ")),
            "{with}"
        );
    }
    let without = bare(&h, &["decisions"]).await;
    same_stderr_without_json(&with, &without);
}
