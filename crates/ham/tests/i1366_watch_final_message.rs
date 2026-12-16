//! Issue 1366: `ham watch <runId> --once --json` of a run that delivered carries the engine's final message as `run.finalMessage`
//! (`{"text", "chars", "cut"}`, or `null` when the run left no message or a blank one), read once from `GET /v1/runs/{runId}/head`
//! against the stand-in stage (the real control-api handler). The text is cleaned and token-redacted (`DeliveredHead::message`) and cut
//! to the first 6,000 characters, the bound of the pull request description. `lastSummary` stays the live status line. A view that shows
//! no delivery, and `--once` without `--json`, read no head; a head read that fails leaves the member out, says so on stderr and changes
//! neither the line nor the exit code.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::watch::{exit_of, watch_once};
use harness_protocol::direct::s3 as direct_s3;
use harness_protocol::envelope::EventType;
use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use support::{Fake, REGION, creds};

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 2,
        base: Duration::from_millis(5),
    })
}

/// A full commit id, made at run time.
fn head() -> String {
    "9d2f".repeat(10)
}

async fn start(fake: &Fake, prompt: &str) -> String {
    let req = serde_json::from_value::<harness_protocol::api::v1::StartDirectRunRequest>(
        json!({"prompt": prompt, "target": {"mode": "s3-only"}, "model": support::MODEL}),
    )
    .unwrap();
    let idem: String = prompt.chars().filter(char::is_ascii_alphanumeric).collect();
    api(fake)
        .start_direct_run(&req, &format!("k-{idem}"))
        .await
        .unwrap()
        .run_id
}

fn bundle(run: &str) -> Vec<u8> {
    let mut b = format!(
        "# v2 git bundle\n{} refs/heads/harness/{run}\n\nPACK",
        head()
    )
    .into_bytes();
    b.extend(std::iter::repeat_n(7u8, 2000));
    b
}

/// A run that delivered its zip and pull request, as run-session's `finalize` writes it, with its verified bundle; `message` is the
/// engine's final message in `evidence/direct.json` (`summary.clineMessage`), and `None` writes no evidence at all.
async fn delivered(fake: &Fake, prompt: &str, message: Option<&str>) -> String {
    let run = start(fake, prompt).await;
    fake.mem.complete_run(&run, true);
    fake.mem.finish_run(&run);
    fake.mem
        .put_object(&s3::verified_bundle_key(&run), bundle(&run));
    if let Some(m) = message {
        fake.mem.put_object(
            &direct_s3::evidence_key(&run),
            json!({"schemaVersion": 1, "runId": run, "outcome": "reported_done", "label": "Cline reported done", "detail": null,
                   "headSource": "final", "headSha": head(), "baseSha": null, "failure": null,
                   "summary": {"schemaVersion": 1, "runId": run, "outcome": "reported_done", "label": "Cline reported done",
                               "clineMessage": m, "rules": []}})
            .to_string()
            .into_bytes(),
        );
    }
    run
}

/// The one JSON line of `ham watch <run> --once --json`, read in process.
async fn once_json(fake: &Fake, run: &str) -> (Value, i32) {
    let mut out = Vec::new();
    let view = watch_once(&api(fake), run, true, &mut out).await.unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text.lines().count(), 1, "one line: {text}");
    (serde_json::from_str(text.trim()).unwrap(), exit_of(&view))
}

/// The head reads the stand-in served for `run`.
fn head_reads(fake: &Fake, run: &str) -> usize {
    let path = format!("/v1/runs/{run}/head");
    fake.mem
        .seen()
        .iter()
        .filter(|s| s.method == "GET" && s.path == path)
        .count()
}

/// `lastSummary` is the live status line of the view, never the final message.
fn assert_last_summary_kept(line: &Value) {
    let agent = &line["run"]["agents"][0];
    assert!(agent["lastSummary"].is_string(), "{line}");
    assert_ne!(
        agent["lastSummary"], line["run"]["finalMessage"]["text"],
        "{line}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1366_a_delivered_runs_once_json_line_carries_the_final_message() {
    let fake = Fake::start().await;
    let message = "hello.py prints 55; the tests in test_hello.py pass.";
    let run = delivered(&fake, "Deliver the message", Some(message)).await;
    let (line, code) = once_json(&fake, &run).await;
    let fm = &line["run"]["finalMessage"];
    assert_eq!(fm["text"], json!(message), "{line}");
    assert_eq!(fm["chars"], json!(message.chars().count()), "{line}");
    assert_eq!(fm["cut"], json!(false), "{line}");
    assert_eq!(code, 0, "a complete run");
    assert_eq!(head_reads(&fake, &run), 1, "one head read");
    assert_last_summary_kept(&line);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1366_a_token_in_the_final_message_reads_redacted_and_an_escape_is_gone() {
    let fake = Fake::start().await;
    let shaped = format!("ghp_{}", "Z9y8".repeat(9));
    let message = format!("Done \u{1b}[31mred\u{1b}[0m; I used {shaped} for the push.");
    let run = delivered(&fake, "Deliver a dirty message", Some(&message)).await;
    let (line, _) = once_json(&fake, &run).await;
    let text = line["run"]["finalMessage"]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no finalMessage.text: {line}"));
    assert!(!text.contains(&shaped), "{text}");
    assert!(text.contains("[redacted]"), "{text}");
    assert!(!text.contains('\u{1b}'), "{text:?}");
    assert!(text.starts_with("Done red;"), "{text:?}");
    assert_last_summary_kept(&line);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1366_a_final_message_over_6000_characters_is_cut_with_its_whole_count() {
    let fake = Fake::start().await;
    // Two-byte characters, so a cut by bytes would differ from the cut by characters.
    let message = "Schritt ä. ".repeat(700);
    let whole = message.chars().count();
    assert!(whole > 6_000);
    let run = delivered(&fake, "Deliver a long message", Some(&message)).await;
    let (line, _) = once_json(&fake, &run).await;
    let fm = &line["run"]["finalMessage"];
    let text = fm["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no finalMessage.text: {line}"));
    assert_eq!(text.chars().count(), 6_000, "the first 6,000 characters");
    let first: String = message.chars().take(6_000).collect();
    assert_eq!(text, first);
    assert_eq!(fm["chars"], json!(whole), "{}", fm["chars"]);
    assert_eq!(fm["cut"], json!(true));
    assert_last_summary_kept(&line);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1366_a_delivered_run_with_no_message_or_a_blank_one_has_final_message_null() {
    let fake = Fake::start().await;
    for (prompt, message) in [
        ("Deliver without evidence", None),
        ("Deliver a blank message", Some(" \n\t ")),
    ] {
        let run = delivered(&fake, prompt, message).await;
        let (line, code) = once_json(&fake, &run).await;
        assert_eq!(
            line["run"].get("finalMessage"),
            Some(&Value::Null),
            "{prompt}: {line}"
        );
        assert_eq!(code, 0, "{prompt}");
        assert_eq!(head_reads(&fake, &run), 1, "{prompt}: one head read");
        assert!(
            line["run"]["agents"][0]["lastSummary"].is_string(),
            "{line}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1366_only_a_json_read_of_a_delivered_run_reads_the_head() {
    let fake = Fake::start().await;
    // An active run that works: no delivery in its view.
    let active = start(&fake, "Work on one file").await;
    fake.mem.harness(
        &active,
        EventType::SessionStarted,
        json!({"agentId": "direct", "engine": "cline", "modelId": support::MODEL}),
    );
    fake.mem.harness(
        &active,
        EventType::GoalStatus,
        json!({"status": "active", "phase": "green"}),
    );
    let (line, code) = once_json(&fake, &active).await;
    assert_eq!(code, 10, "{line}");
    assert!(line["run"].get("finalMessage").is_none(), "{line}");
    assert_eq!(head_reads(&fake, &active), 0, "an active run reads no head");

    // A delivered run read without --json: the status line alone, and no head read.
    let run = delivered(&fake, "Deliver one file", Some("all done")).await;
    let mut out = Vec::new();
    let view = watch_once(&api(&fake), &run, false, &mut out)
        .await
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(!text.contains("all done"), "{text}");
    assert_eq!(exit_of(&view), 0);
    assert_eq!(head_reads(&fake, &run), 0, "a plain --once reads no head");

    // The same run with --json reads the head once.
    let (line, _) = once_json(&fake, &run).await;
    assert_eq!(head_reads(&fake, &run), 1, "{line}");
    assert_eq!(line["run"]["finalMessage"]["text"], json!("all done"));
}

/// Through the binary, for its standard error: a delivered run whose verified bundle is gone, so the head route answers 409
/// `no-delivered-head`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1366_a_head_read_that_fails_keeps_the_line_and_the_exit_code() {
    let fake = Fake::start().await;
    let run = start(&fake, "Deliver with no bundle").await;
    fake.mem.complete_run(&run, true);
    fake.mem.finish_run(&run);
    let h = home::home(&fake, "i1366-head-fails");
    let o = home::ham(&h, &["watch", &run, "--once", "--json"]).await;
    let stdout = home::text(&o.stdout);
    let stderr = home::text(&o.stderr);
    assert_eq!(
        o.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert_eq!(stdout.lines().count(), 1, "one line: {stdout}");
    let line: Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(line["run"]["status"], "complete", "{line}");
    assert!(line["run"].get("finalMessage").is_none(), "{line}");
    assert!(
        line["run"]["agents"][0]["lastSummary"].is_string(),
        "{line}"
    );
    assert_eq!(head_reads(&fake, &run), 1, "the head was asked once");
    assert_eq!(
        stderr
            .lines()
            .filter(|l| l.starts_with("ham: reading the final message: "))
            .count(),
        1,
        "stderr: {stderr}"
    );
}

/// Review: a run that is still active while its pull request is announced has delivered nothing the head route serves (it answers 409
/// `run-active`), so `--once --json` reads no head and warns of nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1366_an_active_run_with_its_pull_request_announced_reads_no_head() {
    let fake = Fake::start().await;
    let run = start(&fake, "Deliver later").await;
    fake.mem.harness(
        &run,
        EventType::SessionStarted,
        json!({"agentId": "direct", "engine": "cline", "modelId": support::MODEL}),
    );
    fake.mem.harness(
        &run,
        EventType::GoalStatus,
        json!({"status": "active", "phase": "delivering"}),
    );
    let pr = fake.mem.pr_url(&run);
    fake.mem
        .harness(&run, EventType::DeliveryPr, json!({"url": pr}));
    let mut out = Vec::new();
    let view = watch_once(&api(&fake), &run, true, &mut out).await.unwrap();
    let line: Value = serde_json::from_slice(&out).unwrap();
    assert!(line["run"]["prUrl"].is_string(), "{line}");
    assert_eq!(exit_of(&view), 10, "{line}");
    assert!(line["run"].get("finalMessage").is_none(), "{line}");
    assert_eq!(head_reads(&fake, &run), 0, "an active run reads no head");
}

/// Review: a warning that cannot be written (standard error closed: the binary's write fails with a broken pipe) keeps the line and the
/// exit code too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1366_a_warning_that_cannot_be_written_keeps_the_line_and_the_exit_code() {
    let fake = Fake::start().await;
    let run = start(&fake, "Deliver with no bundle and no stderr").await;
    fake.mem.complete_run(&run, true);
    fake.mem.finish_run(&run);
    let h = home::home(&fake, "i1366-stderr-closed");
    let mut child = home::command(&h, &["watch", &run, "--once", "--json"], &[])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stderr.take());
    let o = child.wait_with_output().await.unwrap();
    let stdout = home::text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "stdout: {stdout}");
    assert_eq!(stdout.lines().count(), 1, "one line: {stdout}");
    assert_eq!(head_reads(&fake, &run), 1, "the head was asked once");
}

/// Every `.rs` file under `dir`, as its path below `dir` and its text, in a stable order.
fn rust_files(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, String)>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rust_files(root, &path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            out.push((rel, std::fs::read_to_string(&path).unwrap()));
        }
    }
}

/// Review of issue 1366: the full suite of this crate failed one test per run in a ham session, each a stand-in stage on a port the
/// session closes to connect (issues 1295, 1322). No test of this crate starts a tokio listener on port 0 of the loopback address by
/// itself; each takes `support::reachable::reachable_tokio_listener`. The text is made at run time, so this file holds none.
#[test]
fn i1366_no_stand_in_of_the_ham_tests_listens_on_a_bare_port_0() {
    let bare = format!("TcpListener::bind(\"127.0.0.1:{}\").await", 0);
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut files = Vec::new();
    rust_files(&dir, &dir, &mut files);
    assert!(
        files.iter().any(|(f, _)| f == "all.rs"),
        "the tests folder holds all.rs"
    );
    let found: Vec<String> = files
        .iter()
        .flat_map(|(f, text)| {
            text.lines()
                .enumerate()
                .filter(|(_, l)| l.contains(bare.as_str()))
                .map(move |(n, l)| format!("tests/{f}:{}: {}", n + 1, l.trim()))
        })
        .collect();
    assert!(
        found.is_empty(),
        "{} stand-ins listen on a bare port 0; take support::reachable::reachable_tokio_listener:\n{}",
        found.len(),
        found.join("\n")
    );
}
