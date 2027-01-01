//! Issue 1363: one JSON read gives one run's whole state. `ham watch <runId> --once --json` adds to the run's view the members of the run's
//! row of the list, as `ham runs --json` writes them: `lastActivity`, `createdAt`, `session`, `name`, `nameSource`, `tags`, `baseRef` and
//! `target`, beside `savedCopy`, each agent's `turns`, `memoryNotices`, `label` and `outcome`. The row comes from one read of the list with the
//! server filter `q` set to the run id and `since` set to the run's creation time (two tries), after the reads of the run, its events and its messages; only the row of that very run is used. A list
//! read that fails leaves the row's members out (the summary still gives `createdAt`, `session`, `baseRef` and `target`) and changes nothing
//! else. `--once` without `--json` and the followed watch send no list read. The stage is the fake of `support` (the real control-api
//! handler over an in-memory store); nothing leaves 127.0.0.1. Issue 1548: a stage whose detail of the run carries the row is asked for no
//! list (`tests/i1548_one_run_read.rs`); the tests here that count or fail the list read play a stage before that member ([`older`]).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::cli::{ExecContext, run_captured};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::watch::{WatchOptions, exit_of, watch, watch_once};
use ham_core::command::parse;
use ham_core::config::Config;
use harness_protocol::envelope::EventType;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Output;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use support::{AKID, Fake, REGION, SECRET, TOKEN, creds};

const HEAD: &str = "2d6e42d32a71bdcb8d3aa99ab84b28bfd80a3c28";

/// The members of the list row that the view gains, in the order `ham runs --json` names them.
const ROW_MEMBERS: [&str; 8] = [
    "lastActivity",
    "createdAt",
    "session",
    "name",
    "nameSource",
    "tags",
    "baseRef",
    "target",
];

/// The members of the row that the run's own summary also holds.
const SUMMARY_MEMBERS: [&str; 4] = ["createdAt", "session", "baseRef", "target"];

const MEMORY: [&str; 2] = [
    "The harness ended a command of Cline because the session machine was running out of memory, with 812 MiB left.",
    "The guard changed no file of the work and the copies of the work go on.",
];

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 4,
        base: Duration::from_millis(10),
    })
}

async fn start(fake: &Fake, prompt: &str) -> String {
    let req = serde_json::from_value::<harness_protocol::api::v1::StartDirectRunRequest>(
        json!({"prompt": prompt, "target": {"mode": "s3-only"}, "model": support::MODEL}),
    )
    .unwrap();
    let key: String = prompt.chars().filter(char::is_ascii_alphanumeric).collect();
    api(fake)
        .start_direct_run(&req, &format!("k-{key}"))
        .await
        .unwrap()
        .run_id
}

/// An active run that works: its session started, its status, a turn with a saved copy of the work and a notice of the memory guard.
fn working(fake: &Fake, run: &str) {
    fake.mem.harness(
        run,
        EventType::SessionStarted,
        json!({"agentId": "direct", "engine": "cline", "modelId": support::MODEL}),
    );
    fake.mem.harness(
        run,
        EventType::GoalStatus,
        json!({"status": "active", "phase": "green"}),
    );
    fake.mem
        .agent(run, "direct", EventType::TurnStarted, json!({"turn": 1}));
    fake.mem.agent(
        run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "savedCopy": {"at": "2026-12-02T22:22:20Z", "count": 25, "headSha": HEAD, "session": 2}}),
    );
    fake.mem.agent(
        run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "notify", "reason": "memory_guard", "outageMinutes": null,
               "detail": MEMORY.join(" "), "memoryGuard": {"what": "ended", "lines": MEMORY}}),
    );
}

/// The run's name, tags, session and base branch, as the stage stores them: the name and the tags on the run's search item, the session
/// and the branch on the Run item.
fn label(fake: &Fake, run: &str, name: &str, tags: &[&str], session: u32, base: &str) {
    let mut g = fake.mem.inner.lock().unwrap();
    let item = g
        .index
        .values_mut()
        .find(|i| i.run_id == run)
        .unwrap_or_else(|| panic!("no search item of {run}"));
    item.run_name = Some(name.to_string());
    item.run_name_source = Some("ai".to_string());
    item.run_tags = Some(tags.iter().map(ToString::to_string).collect());
    let r = g.runs.get_mut(run).unwrap();
    r.slice = Some(session);
    r.base_ref = Some(base.to_string());
}

/// The label the end of the run writes on its search item.
fn outcome_on_item(fake: &Fake, run: &str, label: &str) {
    let mut g = fake.mem.inner.lock().unwrap();
    let item = g.index.values_mut().find(|i| i.run_id == run).unwrap();
    item.outcome = Some(label.to_string());
}

/// The rows of `ham runs --json`, read through the library with the same stage.
async fn runs_json(fake: &Fake) -> Vec<Value> {
    let api = api(fake);
    let inv = parse(&["runs", "--json"]).unwrap();
    let env = |_: &str| None;
    let downloads = support::scratch("i1363-runs");
    let out = run_captured(
        &inv,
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
    let v: Value = serde_json::from_str(out.stdout_text().trim()).unwrap();
    v["runs"].as_array().unwrap().clone()
}

fn row_of<'a>(rows: &'a [Value], run: &str) -> &'a Value {
    rows.iter()
        .find(|r| r["runId"] == run)
        .unwrap_or_else(|| panic!("no row of {run}: {rows:?}"))
}

/// `watch_once` with `--json`: the one line, parsed, and the view.
async fn once_json(fake: &Fake, run: &str) -> (Value, ham_core::state::RunView) {
    let mut out = Vec::new();
    let view = watch_once(&api(fake), run, true, &mut out).await.unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text.lines().count(), 1, "one line: {text}");
    (serde_json::from_str(text.trim()).unwrap(), view)
}

/// Every member of [`ROW_MEMBERS`] of the view holds the value of the row, and the row holds each of them.
fn assert_row_members(view: &Value, row: &Value) {
    for m in ROW_MEMBERS {
        assert!(row.get(m).is_some(), "the row lacks {m}: {row}");
        assert_eq!(
            view.get(m),
            row.get(m),
            "member {m}: the view {view}\nthe row {row}"
        );
    }
}

/// The stage of a release before issue 1548: the detail of a run carries no `row`, so the client reads the list, as before.
fn older(fake: &Fake) {
    fake.faults
        .predates_detail_row
        .store(true, Ordering::SeqCst);
}

/// The list reads (`GET /v1/runs`, with its query) the stage received since `from`.
fn list_reads(fake: &Fake, from: usize) -> Vec<String> {
    fake.mem.seen()[from..]
        .iter()
        .filter(|s| s.method == "GET" && s.path == "/v1/runs")
        .map(|s| format!("GET {}?{}", s.path, s.query))
        .collect()
}

/// A temp HOME with `~/.config/ham/config.toml` naming the fake, and a `credential_process` profile that prints the test stand-ins.
fn home(fake: &Fake, label: &str) -> support::Scratch {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join(".config/ham")).unwrap();
    std::fs::write(
        root.join(".config/ham/config.toml"),
        format!(
            "apiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint, REGION
        ),
    )
    .unwrap();
    let script = root.join("creds.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho '{{\"Version\": 1, \"AccessKeyId\": \"{AKID}\", \"SecretAccessKey\": \"{SECRET}\", \"SessionToken\": \"{TOKEN}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}'\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {}\n",
            crate::support::script::shell_line(&script),
            REGION
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    std::fs::create_dir_all(root.join("downloads")).unwrap();
    root
}

/// The compiled `ham` with `args`, as a script runs it (no terminal), ended after 60 s.
async fn ham(root: &Path, args: &[&str]) -> Output {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ham"));
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
            cmd.env(k, v);
        }
    }
    cmd.args(args)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("TMPDIR", root)
        .env("HOME", root)
        .env("HAMH_DOWNLOAD_DIR", root.join("downloads"))
        .env("AWS_CONFIG_FILE", root.join("aws-config"))
        .env("AWS_SHARED_CREDENTIALS_FILE", root.join("aws-credentials"))
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .expect("the command did not return within 60 s")
        .unwrap()
}

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// The compiled client, as a coordinator runs it: one `ham watch <runId> --once --json` of an active run with a saved copy, turns and memory
/// notices holds every member of the run's `ham runs --json` row with the same values, beside what the view held before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1363_one_json_read_of_an_active_run_holds_its_list_row_beside_the_view() {
    let fake = Fake::start_with(false).await;
    let run = start(&fake, "Write one file").await;
    working(&fake, &run);
    label(
        &fake,
        &run,
        "Percent change with tests",
        &["topic:calc", "tech:python"],
        2,
        "main",
    );
    let root = home(&fake, "i1363-active");
    let o = ham(&root, &["runs", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let rows: Value = serde_json::from_slice(&o.stdout).unwrap();
    let row = row_of(rows["runs"].as_array().unwrap(), &run).clone();
    let o = ham(&root, &["watch", &run, "--once", "--json"]).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(out.lines().count(), 1, "{}", said(&o));
    let line: Value = serde_json::from_str(out.trim()).unwrap();
    let view = &line["run"];
    assert_row_members(view, &row);
    assert_eq!(view["name"], "Percent change with tests", "{view}");
    assert_eq!(view["nameSource"], "ai", "{view}");
    assert_eq!(view["tags"], json!(["topic:calc", "tech:python"]), "{view}");
    assert_eq!(view["session"], 2, "{view}");
    assert_eq!(view["baseRef"], "main", "{view}");
    // What the view held before stays.
    assert_eq!(view["runId"], run.as_str(), "{view}");
    assert_eq!(view["status"], "active", "{view}");
    assert_eq!(view["savedCopy"]["count"], 25, "{view}");
    assert_eq!(view["savedCopy"]["session"], 2, "{view}");
    assert_eq!(view["agents"][0]["turns"], 1, "{view}");
    assert_eq!(
        view["memoryNotices"][0]["lines"],
        json!(MEMORY),
        "the memory notices: {view}"
    );
}

/// A finished run: the members of the row beside `label` and `outcome`. The view's `outcome` stays the outcome word; the row's `outcome`
/// (the label) does not replace it.
#[tokio::test]
async fn i1363_a_finished_run_holds_its_list_row_beside_label_and_outcome() {
    let fake = Fake::start().await;
    let run = start(&fake, "Deliver one file").await;
    label(&fake, &run, "Deliver one file", &["topic:files"], 1, "main");
    fake.mem.complete_run(&run, true);
    fake.mem.finish_run(&run);
    outcome_on_item(&fake, &run, "Cline reported done");
    let rows = runs_json(&fake).await;
    let row = row_of(&rows, &run).clone();
    let (line, view) = once_json(&fake, &run).await;
    let v = &line["run"];
    assert_row_members(v, &row);
    assert_eq!(v["label"], "Cline reported done", "{v}");
    assert_eq!(v["outcome"], "reported_done", "the outcome word: {v}");
    assert_eq!(
        row["outcome"], "Cline reported done",
        "the row's label: {row}"
    );
    assert_eq!(exit_of(&view), 0);
}

/// The list's filter `q` also passes a run whose prompt holds the id: the view takes only the row of its own run.
#[tokio::test]
async fn i1363_a_run_whose_id_is_in_another_runs_prompt_gets_only_its_own_row() {
    let fake = Fake::start().await;
    older(&fake);
    let first = start(&fake, "Write one file").await;
    working(&fake, &first);
    label(&fake, &first, "The first run", &["topic:first"], 3, "main");
    let second = start(&fake, &format!("Follow up on run {first}")).await;
    label(
        &fake,
        &second,
        "The second run",
        &["topic:second"],
        1,
        "develop",
    );
    // The premise: the stage answers the filter with both runs, the newer first.
    let filter = ham_core::run_index::RunFilter {
        q: Some(first.clone()),
        ..ham_core::run_index::RunFilter::default()
    };
    let both = api(&fake).run_rows_all(&filter).await.unwrap();
    assert_eq!(both.len(), 2, "{both:?}");
    let rows = runs_json(&fake).await;
    let (line, _) = once_json(&fake, &first).await;
    assert_row_members(&line["run"], row_of(&rows, &first));
    assert_eq!(line["run"]["name"], "The first run", "{line}");
    assert_eq!(line["run"]["session"], 3, "{line}");
    let (line, _) = once_json(&fake, &second).await;
    assert_row_members(&line["run"], row_of(&rows, &second));
    assert_eq!(line["run"]["baseRef"], "develop", "{line}");
}

/// A list read that fails: the view is printed with the members it had, without the members only the row gives (`lastActivity`, `name`,
/// `nameSource`, `tags`), with those the run's summary gives, and the exit code is the view's.
#[tokio::test]
async fn i1363_a_list_read_that_fails_prints_the_view_without_the_rows_members_and_keeps_the_code()
{
    let fake = Fake::start().await;
    older(&fake);
    let run = start(&fake, "Write one file").await;
    working(&fake, &run);
    label(&fake, &run, "Percent change", &["topic:calc"], 2, "main");
    let (good, good_view) = once_json(&fake, &run).await;
    // The calls of a read without the list; from the call after them on (the list read and its retries) the stage answers 503.
    let before = fake.faults.v1_calls.load(Ordering::SeqCst);
    watch_once(&api(&fake), &run, false, &mut Vec::new())
        .await
        .unwrap();
    let now = fake.faults.v1_calls.load(Ordering::SeqCst);
    fake.faults
        .v1_fail_from
        .store(now + (now - before) + 1, Ordering::SeqCst);
    let from = fake.mem.seen().len();
    let (failed, view) = once_json(&fake, &run).await;
    fake.faults.v1_fail_from.store(0, Ordering::SeqCst);
    // Two tries, as the read of the messages (issue 1325): a list that keeps failing adds one wait, not the four of this client's reads.
    assert_eq!(
        list_reads(&fake, from).len(),
        2,
        "the list read is tried twice: {:?}",
        list_reads(&fake, from)
    );
    let (f, g) = (&failed["run"], &good["run"]);
    for m in ["lastActivity", "name", "nameSource", "tags"] {
        assert!(f.get(m).is_none(), "{m} without a row: {f}");
        assert!(g.get(m).is_some(), "{m} with the row: {g}");
    }
    let detail = api(&fake).get_run(&run).await.unwrap();
    let summary = serde_json::to_value(&detail.summary).unwrap();
    for m in SUMMARY_MEMBERS {
        assert!(summary.get(m).is_some(), "the summary holds {m}: {summary}");
        assert_eq!(f.get(m), summary.get(m), "{m} from the summary: {f}");
    }
    for (k, v) in g.as_object().unwrap() {
        if !ROW_MEMBERS.contains(&k.as_str()) {
            assert_eq!(f.get(k), Some(v), "member {k} is unchanged: {f}");
        }
    }
    assert_eq!(exit_of(&view), exit_of(&good_view));
    assert_eq!(exit_of(&view), 10);
}

/// `--once` without `--json` and the followed `ham watch --json` read no list; `--once --json` reads it once, with the run id as `q`.
#[tokio::test]
async fn i1363_only_once_with_json_reads_the_list_and_with_the_run_id_as_q() {
    let fake = Fake::start().await;
    older(&fake);
    let run = start(&fake, "Write one file").await;
    working(&fake, &run);
    let from = fake.mem.seen().len();
    watch_once(&api(&fake), &run, false, &mut Vec::new())
        .await
        .unwrap();
    assert!(
        list_reads(&fake, from).is_empty(),
        "{:?}",
        list_reads(&fake, from)
    );
    let from = fake.mem.seen().len();
    watch_once(&api(&fake), &run, true, &mut Vec::new())
        .await
        .unwrap();
    let created = api(&fake).get_run(&run).await.unwrap().summary.created_at;
    assert_eq!(
        list_reads(&fake, from),
        [format!(
            "GET /v1/runs?q={run}&since={}",
            ham_core::run_index::percent_encode(&created)
        )],
        "one list read, filtered by the run id and the run's creation time"
    );
    fake.mem.complete_run(&run, false);
    let from = fake.mem.seen().len();
    let opts = WatchOptions {
        interval: Duration::from_millis(20),
        json: true,
        download_dir: None,
    };
    watch(&api(&fake), &run, &opts, &mut Vec::new(), &mut Vec::new())
        .await
        .unwrap();
    assert!(
        list_reads(&fake, from).is_empty(),
        "the followed watch: {:?}",
        list_reads(&fake, from)
    );
}

/// The owner check stays first: the first request of `--once --json` is `GET /v1/runs/{runId}`, and the list read comes after the reads
/// of the run's events and messages.
#[tokio::test]
async fn i1363_the_first_request_stays_the_run_and_the_list_read_comes_last() {
    let fake = Fake::start().await;
    older(&fake);
    let run = start(&fake, "Read the run first").await;
    working(&fake, &run);
    let from = fake.mem.seen().len();
    once_json(&fake, &run).await;
    let seen: Vec<String> = fake.mem.seen()[from..]
        .iter()
        .map(|s| format!("{} {}", s.method, s.path))
        .collect();
    assert_eq!(
        seen.first().map(String::as_str),
        Some(format!("GET /v1/runs/{run}").as_str()),
        "the first request of --once: {seen:?}"
    );
    assert_eq!(
        seen.last().map(String::as_str),
        Some("GET /v1/runs"),
        "the list read comes last: {seen:?}"
    );
    assert!(
        seen.iter().any(|s| s.ends_with("/events")),
        "the events were read: {seen:?}"
    );
}

/// Review of issue 1363: the list read ends at the run's creation time (`since`); an older run behind newer ones, on the last of several
/// pages of the stage's store, still gets its own row.
#[tokio::test]
async fn i1363_an_older_run_behind_newer_ones_gets_its_row() {
    let fake = Fake::start().await;
    older(&fake);
    let older = start(&fake, "The oldest run").await;
    label(&fake, &older, "The oldest", &["topic:old"], 1, "main");
    for n in 0..5 {
        start(&fake, &format!("Newer run {n} names {older}")).await;
    }
    let rows = runs_json(&fake).await;
    fake.mem.runs_page.store(2, Ordering::SeqCst);
    let (line, _) = once_json(&fake, &older).await;
    assert_row_members(&line["run"], row_of(&rows, &older));
    assert_eq!(line["run"]["name"], "The oldest", "{line}");
}

/// Review of issue 1363: a name and tags that hold terminal escapes are written as `ham runs --json` writes them (`cli::run_json`), cleaned
/// of the escape, byte for byte the row's value.
#[tokio::test]
async fn i1363_a_name_with_an_escape_is_written_as_the_list_writes_it() {
    let fake = Fake::start().await;
    let run = start(&fake, "Write one file").await;
    working(&fake, &run);
    label(
        &fake,
        &run,
        "Fix \u{1b}[31mred\u{1b}[0m",
        &["topic:calc"],
        1,
        "main",
    );
    let rows = runs_json(&fake).await;
    let row = row_of(&rows, &run).clone();
    let (line, _) = once_json(&fake, &run).await;
    assert_row_members(&line["run"], &row);
    assert!(
        !line.to_string().contains("\\u001b"),
        "no escape is written: {line}"
    );
}
