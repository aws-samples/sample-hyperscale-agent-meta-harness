//! Issues 1068, 1079 and 1125: a script reads one run without following it or downloading anything, and starts or waits without the
//! zip. `ham watch <runId> --once` reads the run once and prints the line a follow prints first (with `--json` the view, which carries
//! the newest saved copy and each agent's turns), downloads nothing and returns with the code of the run's status. `--no-download`
//! follows the run in lines and fetches no zip; a start with `--no-follow` returns after its line. [`follow_of_watch`] and
//! [`follow_of_start`] are the choices `ham` makes from the options.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::watch::{
    Follow, WatchOptions, exit_of, follow_of_start, follow_of_watch, watch, watch_once,
};
use harness_protocol::envelope::EventType;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use support::{Fake, REGION, creds};

const HEAD: &str = "2d6e42d32a71bdcb8d3aa99ab84b28bfd80a3c28";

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

/// An active run that works: its session started, its status, two turns of the direct agent and a saved copy of the work.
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
    fake.mem.agent(
        run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "savedCopy": {"at": "2026-12-02T22:22:20Z", "count": 25, "headSha": HEAD, "session": 1}}),
    );
}

/// The requests of the run's own paths that fetch a zip: the artifact list or a presigned download.
fn downloads(fake: &Fake, run: &str) -> Vec<String> {
    fake.mem
        .seen()
        .into_iter()
        .filter(|s| {
            s.path.contains(run) && (s.path.contains("artifacts") || s.path.contains("download"))
        })
        .map(|s| format!("{} {}", s.method, s.path))
        .collect()
}

#[tokio::test]
async fn i1079_once_reads_an_active_run_once_with_its_saved_copy_and_turns() {
    let fake = Fake::start().await;
    let run = start(&fake, "Write one file").await;
    working(&fake, &run);
    let mut out = Vec::new();
    let view = watch_once(&api(&fake), &run, true, &mut out).await.unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text.lines().count(), 1, "one line: {text}");
    let line: Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(line["run"]["status"], "active", "{line}");
    assert_eq!(line["run"]["savedCopy"]["count"], 25, "{line}");
    assert_eq!(
        line["run"]["savedCopy"]["at"], "2026-12-02T22:22:20Z",
        "{line}"
    );
    let agents = line["run"]["agents"].as_array().unwrap();
    assert!(
        agents
            .iter()
            .any(|a| a["agentId"] == "direct" && a["turns"].is_number()),
        "{line}"
    );
    assert_eq!(exit_of(&view), 10, "the code of an active run");
    assert!(
        downloads(&fake, &run).is_empty(),
        "{:?}",
        downloads(&fake, &run)
    );
}

#[tokio::test]
async fn i1079_once_on_an_ended_run_returns_its_code_and_downloads_nothing() {
    let fake = Fake::start().await;
    let done = start(&fake, "Finish one file").await;
    fake.mem.complete_run(&done, true);
    let mut out = Vec::new();
    let view = watch_once(&api(&fake), &done, true, &mut out)
        .await
        .unwrap();
    assert_eq!(exit_of(&view), 0, "a complete run");
    let line: Value = serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
    assert!(
        line["run"]["zip"].is_object(),
        "the view names the zip: {line}"
    );
    assert!(
        downloads(&fake, &done).is_empty(),
        "{:?}",
        downloads(&fake, &done)
    );

    let blocked = start(&fake, "Block one file").await;
    fake.mem.block_direct_run(
        &blocked,
        "the session ended before any work was saved",
        None,
    );
    let mut out = Vec::new();
    let view = watch_once(&api(&fake), &blocked, false, &mut out)
        .await
        .unwrap();
    assert_eq!(exit_of(&view), 12, "a blocked run");
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text.lines().count(), 1, "one status line: {text}");
    assert!(
        serde_json::from_str::<Value>(text.trim()).is_err(),
        "a line, not JSON: {text}"
    );
}

#[tokio::test]
async fn i1079_once_on_a_run_whose_session_has_not_started_reads_it_active() {
    // A run whose session has not begun: the event the service wrote when it created the run names its status.
    let fake = Fake::start().await;
    let run = start(&fake, "Wait for the session").await;
    let mut out = Vec::new();
    let view = watch_once(&api(&fake), &run, true, &mut out).await.unwrap();
    let line: Value = serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
    assert_eq!(line["run"]["status"], "active", "{line}");
    assert!(line["run"]["phase"].is_string(), "{line}");
    assert_eq!(
        exit_of(&view),
        10,
        "the code of an active run, not of an unknown state"
    );
}

#[tokio::test]
async fn i1079_once_for_a_run_that_is_not_the_callers_fails() {
    let fake = Fake::start().await;
    let mut out = Vec::new();
    let read = watch_once(&api(&fake), "01K6A0000000000000000000S7", true, &mut out).await;
    assert!(read.is_err(), "no run: {read:?}");
    assert!(out.is_empty(), "nothing is printed");
}

/// The owner check comes first: `--once` reads the run (`GET /v1/runs/{id}`, which the service refuses for a run of another caller)
/// before it reads any event, so it prints nothing of a run it may not read.
#[tokio::test]
async fn i1079_once_reads_the_run_before_its_events() {
    let fake = Fake::start().await;
    let run = start(&fake, "Read the run first").await;
    let before = fake.mem.seen().len();
    let mut out = Vec::new();
    watch_once(&api(&fake), &run, true, &mut out).await.unwrap();
    let seen: Vec<String> = fake.mem.seen()[before..]
        .iter()
        .map(|s| format!("{} {}", s.method, s.path))
        .collect();
    assert_eq!(
        seen.first().map(String::as_str),
        Some(format!("GET /v1/runs/{run}").as_str()),
        "the first request of --once: {seen:?}"
    );
}

#[tokio::test]
async fn i1068_a_follow_without_the_download_ends_with_the_runs_code_and_fetches_no_zip() {
    let fake = Fake::start().await;
    let run = start(&fake, "Deliver one file").await;
    fake.mem.complete_run(&run, true);
    let home = support::scratch("i1068");
    let opts = WatchOptions {
        interval: Duration::from_millis(20),
        json: true,
        download_dir: match follow_of_watch(true, false, true, false) {
            Follow::Lines { download } => download.then(|| home.to_path_buf()),
            other => panic!("{other:?}"),
        },
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let done = watch(&api(&fake), &run, &opts, &mut out, &mut err)
        .await
        .unwrap();
    assert_eq!(exit_of(&done.view), 0);
    assert!(done.pulled.is_none(), "nothing was downloaded");
    assert!(
        downloads(&fake, &run)
            .iter()
            .all(|p| !p.contains("download")),
        "{:?}",
        downloads(&fake, &run)
    );
}

#[test]
fn i1068_the_options_choose_how_the_run_is_followed() {
    // (no_download, once, json, terminal)
    assert_eq!(
        follow_of_watch(false, false, false, true),
        Follow::Dashboard
    );
    assert_eq!(
        follow_of_watch(false, false, true, true),
        Follow::Lines { download: true }
    );
    assert_eq!(
        follow_of_watch(false, false, false, false),
        Follow::Lines { download: true }
    );
    // The dashboard downloads the zip, so --no-download follows in lines on a terminal too.
    assert_eq!(
        follow_of_watch(true, false, false, true),
        Follow::Lines { download: false }
    );
    assert_eq!(
        follow_of_watch(true, false, true, false),
        Follow::Lines { download: false }
    );
    assert_eq!(follow_of_watch(false, true, false, true), Follow::Once);
    assert_eq!(follow_of_watch(true, true, true, false), Follow::Once);
    // (no_follow, json, terminal)
    assert_eq!(follow_of_start(true, false, true), Follow::Detach);
    assert_eq!(follow_of_start(true, true, false), Follow::Detach);
    assert_eq!(follow_of_start(false, false, true), Follow::Dashboard);
    assert_eq!(
        follow_of_start(false, true, true),
        Follow::Lines { download: true }
    );
}
