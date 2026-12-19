//! Issue 1245: one watch per session of a coordinator, against the stand-in stage (the real control-api handler). Runs started with
//! `--session s1` are registered on the stage; `ham watch --session s1` reads the stage alone, so a watch that starts later, or a reader
//! that was away, sees every transition the stage holds as not acknowledged: three runs that paused and completed while no watch ran
//! show on the next read with their ids and zips, `--ack` records one on the stage, and the next reads leave it out. The list of runs is
//! served from a copy taken before the acknowledgment, as the owner index can be a moment behind the table: the acknowledgments come
//! from each run's own read. A watch reads and acknowledges and does nothing else: no request but GETs and the one POST of `--ack`.
//! Empty, unreadable and stale watches never exit 0.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::https::HttpsPlane;
use ham::session_watch::{SessionWatchOptions, follow};
use ham::sigv4::Signer;
use ham_core::command::PullArtifact;
use harness_protocol::envelope::{EventType, Payload};
use home::{Home, ham, json_lines, text};
use serde_json::{Value, json};
use std::io::Write;
use std::process::Output;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{Fake, REGION, creds, sha256_hex, zip_bytes};

const REASON: &str = "total_time: the run used the 24 hours it was given";

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 2,
        base: Duration::from_millis(5),
    })
}

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        text(&o.stdout),
        text(&o.stderr)
    )
}

/// A run started by the program as a script starts it, with `--session`, returning at once.
async fn start(h: &Home, prompt: &str, session: &str) -> String {
    let o = ham(
        h,
        &[
            prompt,
            "--s3-only",
            "--direct",
            "--model",
            support::MODEL,
            "--no-rules",
            "--no-follow",
            "--session",
            session,
            "--json",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let line = json_lines(&o)
        .into_iter()
        .find(|l| l["runId"].is_string())
        .unwrap();
    line["runId"].as_str().unwrap().to_string()
}

/// The id of the run's first harness `goal.status` with `status`.
fn status_event(fake: &Fake, run: &str, status: &str) -> String {
    let g = fake.mem.inner.lock().unwrap();
    g.events
        .iter()
        .filter(|e| e.run_id == run && e.event_type == EventType::GoalStatus)
        .find(|e| matches!(&e.payload, Payload::Inline { value } if value["status"] == status))
        .map(|e| e.event_id.clone())
        .unwrap()
}

/// The harness side of a run that stopped paused at its total time and delivered its work: the status, the zip and `run.completed`.
fn pause(fake: &Fake, run: &str) -> String {
    fake.mem.harness(
        run,
        EventType::GoalStatus,
        json!({"status": "paused", "phase": "delivering"}),
    );
    let bytes = zip_bytes(2000);
    let (id, sha) = fake.mem.deliverable(run, bytes);
    fake.mem.harness(
        run,
        EventType::DeliveryReady,
        json!({"artifactId": id, "sha256": sha, "sizeBytes": 2000}),
    );
    fake.mem
        .harness(run, EventType::RunCompleted, json!({"status": "paused"}));
    fake.mem.set_status(run, "paused", Some(REASON));
    sha
}

fn complete(fake: &Fake, run: &str) -> String {
    let (_, sha) = fake.mem.complete_run(run, true).unwrap();
    fake.mem.finish_run(run);
    sha
}

fn kind<'a>(lines: &'a [Value], k: &str) -> Vec<&'a Value> {
    lines.iter().filter(|l| l.get(k).is_some()).collect()
}

async fn once(h: &Home, session: &str) -> (Output, Vec<Value>) {
    let o = ham(h, &["watch", "--session", session, "--once", "--json"]).await;
    let lines = json_lines(&o);
    for l in &lines {
        assert_eq!(l["session"], json!(session), "{l}");
    }
    (o, lines)
}

/// Every request after the starts is a GET, but the POST of `--ack`: the watch accepts, resumes, downloads and answers nothing.
fn only_reads_and_acks(fake: &Fake, after: usize) {
    for s in fake.mem.seen().into_iter().skip(after) {
        if s.path.starts_with("/objects/") {
            continue;
        }
        assert!(
            s.method == "GET" || (s.method == "POST" && s.path.ends_with("/watch/ack")),
            "{} {}",
            s.method,
            s.path
        );
        assert!(!s.path.contains("download"), "{} {}", s.method, s.path);
    }
}

/// Three runs of the session; while no watch runs, one pauses and two complete with zips. Returns (paused, done, done2) with their
/// transition ids and zip SHA-256s.
async fn three_runs(fake: &Fake, h: &Home) -> Vec<(String, String, String)> {
    let a = start(h, "Write file a", "s1").await;
    let b = start(h, "Write file b", "s1").await;
    let c = start(h, "Write file c", "s1").await;
    let (o, lines) = once(h, "s1").await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let registered: Vec<String> = kind(&lines, "registered")
        .iter()
        .map(|l| l["registered"]["runId"].as_str().unwrap().to_string())
        .collect();
    for run in [&a, &b, &c] {
        assert!(registered.contains(run), "{run} in {registered:?}");
    }
    assert!(kind(&lines, "transition").is_empty(), "{lines:?}");
    let summary = kind(&lines, "summary")[0]["summary"].clone();
    assert_eq!(
        (summary["runs"].clone(), summary["open"].clone()),
        (json!(3), json!(3)),
        "{summary}"
    );
    // No watch runs now.
    let pa = pause(fake, &a);
    let sb = complete(fake, &b);
    let sc = complete(fake, &c);
    vec![
        (a.clone(), status_event(fake, &a, "paused"), pa),
        (b.clone(), status_event(fake, &b, "complete"), sb),
        (c.clone(), status_event(fake, &c, "complete"), sc),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_a_start_with_a_session_sends_the_member_and_the_stage_names_it() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-start");
    let run = start(&h, "Write one file", "s1").await;
    let sent = fake.mem.posts("/v1/direct/runs");
    let body: Value = serde_json::from_slice(&sent.last().unwrap().body).unwrap();
    assert_eq!(body["watchSession"], json!("s1"), "{body}");
    assert_eq!(
        fake.mem.stored_request_of(&run)["watchSession"],
        json!("s1")
    );
    let detail = api(&fake).get_run(&run).await.unwrap();
    assert_eq!(detail.summary.watch_session.as_deref(), Some("s1"));
    // A bad name stops the start before anything is sent.
    let before = fake.mem.posts("/v1/direct/runs").len();
    let o = ham(
        &h,
        &[
            "Write one file",
            "--s3-only",
            "--direct",
            "--no-rules",
            "--session",
            "Bad/Name",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    assert!(text(&o.stderr).contains("--session"), "{}", said(&o));
    assert_eq!(
        fake.mem.posts("/v1/direct/runs").len(),
        before,
        "nothing was sent"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_after_a_disconnect_one_read_shows_the_three_transitions_and_their_zips() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-reconnect");
    let runs = three_runs(&fake, &h).await;
    let seen_before = fake.mem.seen().len();
    let (o, lines) = once(&h, "s1").await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let ts = kind(&lines, "transition");
    assert_eq!(ts.len(), 3, "{lines:?}");
    for (run, tid, sha) in &runs {
        let t = ts
            .iter()
            .find(|t| t["transition"]["runId"] == run.as_str())
            .unwrap_or_else(|| panic!("no transition of {run}: {lines:?}"));
        assert_eq!(t["transition"]["transitionId"], json!(tid), "{t}");
        assert_eq!(t["transition"]["zip"]["sha256"], json!(sha), "{t}");
    }
    let paused = ts
        .iter()
        .find(|t| t["transition"]["runId"] == runs[0].0.as_str())
        .unwrap();
    assert_eq!(paused["transition"]["kind"], json!("paused"), "{paused}");
    assert_eq!(paused["transition"]["reason"], json!(REASON), "{paused}");
    let summary = kind(&lines, "summary")[0]["summary"].clone();
    assert_eq!(summary["outstanding"], json!(3), "{summary}");
    only_reads_and_acks(&fake, seen_before);
    // The referenced evidence is retrievable without a manual sweep: ham pull gets the zip each transition names.
    for (run, _, sha) in &runs {
        let dir = support::scratch(&format!("i1245-pull-{run}"));
        let got = ham::pull::pull(&api(&fake), run, &PullArtifact::Zip, &dir)
            .await
            .unwrap();
        assert_eq!(sha256_hex(&std::fs::read(&got.path).unwrap()), *sha);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_an_ack_survives_replays_and_a_follow_prints_each_other_transition_once() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-ack");
    let runs = three_runs(&fake, &h).await;
    let (paused, paused_id, _) = runs[0].clone();
    // The list is a moment behind the table from now on: it still shows every run without its acknowledgments.
    fake.mem.freeze_list();
    let seen_before = fake.mem.seen().len();
    let o = ham(
        &h,
        &[
            "watch",
            "--session",
            "s1",
            "--ack",
            &format!("{paused}:{paused_id}"),
            "--json",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let ack = json_lines(&o)
        .into_iter()
        .find(|l| l.get("ack").is_some())
        .unwrap();
    assert_eq!(ack["ack"]["recorded"], json!(true), "{ack}");
    // Acknowledging it again says that the stage knew it.
    let o = ham(
        &h,
        &[
            "watch",
            "--session",
            "s1",
            "--ack",
            &format!("{paused}:{paused_id}"),
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert!(text(&o.stdout).contains("already"), "{}", said(&o));
    for _ in 0..2 {
        let (o, lines) = once(&h, "s1").await;
        assert_eq!(o.status.code(), Some(0), "{}", said(&o));
        let ts: Vec<String> = kind(&lines, "transition")
            .iter()
            .map(|t| t["transition"]["runId"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(ts.len(), 2, "{lines:?}");
        assert!(
            !ts.contains(&paused),
            "the acknowledged one is left out: {lines:?}"
        );
        let registered = kind(&lines, "registered").len();
        assert_eq!(
            registered, 3,
            "the acknowledged run stays in the session: {lines:?}"
        );
    }
    // A follow over several cycles prints each of the two once and the acknowledged one never.
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let sink = Sink(out.clone());
    let opts = SessionWatchOptions {
        session: "s1".into(),
        json: true,
        interval: Duration::from_millis(20),
        heartbeat: Duration::from_millis(30),
        stale_after: Duration::from_secs(30),
        settle: Duration::from_millis(10),
        max_cycles: Some(5),
        no_progress_after: None,
    };
    let code = follow(&api(&fake), &opts, sink).await;
    assert_eq!(
        code, 1,
        "a follow that stops at its cycle bound says it did not end by itself"
    );
    let lines: Vec<Value> = String::from_utf8(out.lock().unwrap().clone())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let ts: Vec<String> = kind(&lines, "transition")
        .iter()
        .map(|t| t["transition"]["runId"].as_str().unwrap().to_string())
        .collect();
    let mut want = vec![runs[1].0.clone(), runs[2].0.clone()];
    want.sort();
    let mut got = ts.clone();
    got.sort();
    assert_eq!(got, want, "{lines:?}");
    assert!(kind(&lines, "heartbeat").len() >= 2, "{lines:?}");
    only_reads_and_acks(&fake, seen_before);
    let acks = fake
        .mem
        .seen()
        .iter()
        .filter(|s| s.method == "POST" && s.path.ends_with("/watch/ack"))
        .count();
    assert_eq!(acks, 2, "the two --ack calls and nothing else");
}

/// A writer the follow prints into.
struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_empty_unreadable_and_stale_watches_never_exit_0() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-empty");
    // A session no run carries.
    let o = ham(&h, &["watch", "--session", "nobody", "--once"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert!(text(&o.stdout).contains("--session nobody"), "{}", said(&o));
    // A stage that does not answer.
    let run = start(&h, "Write one file", "s1").await;
    let _ = run;
    fake.faults.v1_fail_from.store(
        fake.faults.v1_calls.load(Ordering::SeqCst) + 1,
        Ordering::SeqCst,
    );
    let o = ham(&h, &["watch", "--session", "s1", "--once"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let out = text(&o.stdout) + &text(&o.stderr);
    assert!(out.contains("could not be read"), "{}", said(&o));
    // A follow whose stage stops answering after the first read: stale after --stale-after, exit 1.
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-stale");
    start(&h, "Write one file", "s1").await;
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let opts = SessionWatchOptions {
        session: "s1".into(),
        json: true,
        interval: Duration::from_millis(20),
        heartbeat: Duration::from_secs(60),
        stale_after: Duration::from_millis(150),
        settle: Duration::from_millis(10),
        max_cycles: Some(200),
        no_progress_after: None,
    };
    let first_read = fake.faults.v1_calls.load(Ordering::SeqCst) + 4;
    fake.faults.v1_fail_from.store(first_read, Ordering::SeqCst);
    let code = follow(&api(&fake), &opts, Sink(out.clone())).await;
    assert_eq!(code, 1);
    let lines: Vec<Value> = String::from_utf8(out.lock().unwrap().clone())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let stale = kind(&lines, "stale");
    assert_eq!(stale.len(), 1, "{lines:?}");
    assert!(
        stale[0]["stale"]["lastCompleteRead"].is_string(),
        "{lines:?}"
    );
    assert!(
        kind(&lines, "summary").is_empty(),
        "no all-clear: {lines:?}"
    );
    // An empty session that a follow watches is never done: its heartbeat says no run carries the session.
    let fake = Fake::start().await;
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let opts = SessionWatchOptions {
        session: "nobody".into(),
        json: false,
        interval: Duration::from_millis(10),
        heartbeat: Duration::from_millis(10),
        stale_after: Duration::from_secs(30),
        settle: Duration::from_millis(10),
        max_cycles: Some(3),
        no_progress_after: None,
    };
    assert_eq!(follow(&api(&fake), &opts, Sink(out.clone())).await, 1);
    let said = String::from_utf8(out.lock().unwrap().clone()).unwrap();
    assert!(said.contains("no run carries the session"), "{said}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_an_older_stage_is_named_and_nothing_is_sent_again_without_the_member() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-older");
    fake.faults
        .predates_watch_session
        .store(true, Ordering::SeqCst);
    let o = ham(
        &h,
        &[
            "Write one file",
            "--s3-only",
            "--direct",
            "--no-rules",
            "--no-follow",
            "--session",
            "s1",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let err = text(&o.stderr);
    assert!(
        err.contains("predates session watches") && err.contains("ham update"),
        "{err}"
    );
    assert_eq!(
        fake.mem.posts("/v1/direct/runs").len(),
        1,
        "the start is not sent again without the member"
    );
    assert!(fake.mem.run_ids().is_empty());
    fake.faults
        .predates_watch_session
        .store(false, Ordering::SeqCst);
    let run = start(&h, "Write one file", "s1").await;
    // A transition of the run: `--ack` posts only an id the run's own read holds.
    pause(&fake, &run);
    let paused = status_event(&fake, &run, "paused");
    fake.faults.ack_route_missing.store(true, Ordering::SeqCst);
    let o = ham(
        &h,
        &[
            "watch",
            "--session",
            "s1",
            "--ack",
            &format!("{run}:{paused}"),
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert!(
        text(&o.stderr).contains("predates session watches"),
        "{}",
        said(&o)
    );
}

/// Review of issue 1245: a run whose coding agent asks a question is a `waiting` transition, and the session watch reads every run by its
/// own GET, so that read must carry the open question (`needsInput`), as the list does. The id is the question's request id.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_a_run_that_asks_a_question_shows_as_waiting_with_the_request_id() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-waiting");
    let run = start(&h, "Write one file", "s1").await;
    let request = fake.mem.needs_input(&run, "engine_stop");
    let (o, lines) = once(&h, "s1").await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let ts = kind(&lines, "transition");
    assert_eq!(ts.len(), 1, "{lines:?}");
    assert_eq!(ts[0]["transition"]["kind"], json!("waiting"), "{lines:?}");
    assert_eq!(
        ts[0]["transition"]["transitionId"],
        json!(request),
        "{lines:?}"
    );
    let detail = api(&fake).get_run(&run).await.unwrap();
    assert_eq!(
        detail.summary.needs_input.map(|q| q.request_id).as_deref(),
        Some(request.as_str())
    );
}

// ---- review of issue 1245 ---------------------------------------------------------------------------------------------------------------

/// The JSON lines a follow printed so far.
fn lines_of(out: &Arc<Mutex<Vec<u8>>>) -> Vec<Value> {
    String::from_utf8(out.lock().unwrap().clone())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The options of a follow in a test: short intervals, a cycle bound.
fn follow_opts(json: bool, cycles: u32) -> SessionWatchOptions {
    SessionWatchOptions {
        session: "s1".into(),
        json,
        interval: Duration::from_millis(20),
        heartbeat: Duration::from_millis(50),
        stale_after: Duration::from_secs(60),
        settle: Duration::from_millis(10),
        max_cycles: Some(cycles),
        no_progress_after: None,
    }
}

/// Waits until `seen` holds for the follow's lines, at most 20 s.
async fn until_lines(out: &Arc<Mutex<Vec<u8>>>, seen: impl Fn(&[Value]) -> bool) {
    for _ in 0..2000 {
        if seen(&lines_of(out)) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "the follow never printed what the test waits for: {:?}",
        lines_of(out)
    );
}

fn transitions_of(lines: &[Value], run: &str) -> Vec<Value> {
    kind(lines, "transition")
        .into_iter()
        .filter(|t| t["transition"]["runId"] == run)
        .map(|t| t["transition"].clone())
        .collect()
}

/// HIGH: only `complete` and `cleared` are terminal. A blocked run that the coordinator acknowledged can still be cleared by a cancel, and
/// the follow prints that transition.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_a_blocked_run_that_was_acknowledged_and_then_cancelled_prints_its_cleared_transition()
 {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-cleared");
    let run = start(&h, "Write one file", "s1").await;
    fake.mem
        .block_direct_run(&run, "the tests cannot run here", None);
    fake.mem
        .set_status(&run, "blocked", Some("blocked: the tests cannot run here"));
    let blocked = status_event(&fake, &run, "blocked");
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let api = Arc::new(api(&fake));
    let task = {
        let (api, out) = (api.clone(), out.clone());
        tokio::spawn(async move { follow(&*api, &follow_opts(true, 100_000), Sink(out)).await })
    };
    until_lines(&out, |l| !transitions_of(l, &run).is_empty()).await;
    let ack = api.ack_watch(&run, "s1", &blocked).await.unwrap();
    assert!(ack.recorded, "{ack:?}");
    // A read after the acknowledgment: the run has no outstanding transition any more.
    let beats = kind(&lines_of(&out), "heartbeat").len();
    until_lines(&out, |l| {
        kind(l, "heartbeat")
            .iter()
            .skip(beats)
            .any(|b| b["heartbeat"]["outstanding"] == 0)
    })
    .await;
    api.cancel_run(&run).await.unwrap();
    let cleared = status_event(&fake, &run, "cleared");
    until_lines(&out, |l| {
        transitions_of(l, &run)
            .iter()
            .any(|t| t["kind"] == "cleared" && t["transitionId"] == cleared.as_str())
    })
    .await;
    task.abort();
}

/// MEDIUM 1: a later read pages the owner's list until it reaches runs created before the previous read, so a session run behind more
/// than one page of newer runs is found.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_a_session_run_behind_a_page_of_newer_runs_is_found_by_a_follow() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-pages");
    fake.mem.runs_page.store(2, Ordering::SeqCst);
    // The list holds nothing while the runs start, as an index a moment behind.
    fake.mem.freeze_list();
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let api = Arc::new(api(&fake));
    let task = {
        let (api, out) = (api.clone(), out.clone());
        tokio::spawn(async move { follow(&*api, &follow_opts(true, 100_000), Sink(out)).await })
    };
    until_lines(&out, |l| !kind(l, "heartbeat").is_empty()).await;
    let run = start(&h, "Write file a", "s1").await;
    for p in ["Write file b", "Write file c", "Write file d"] {
        start(&h, p, "other").await;
    }
    // The index catches up: the session's run is on the second page.
    fake.mem.freeze_list();
    until_lines(&out, |l| {
        kind(l, "registered")
            .iter()
            .any(|r| r["registered"]["runId"] == run.as_str())
    })
    .await;
    task.abort();
}

/// MEDIUM 2: a transition printed while a record was not there yet is printed once more, once, when the record arrives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_a_transition_printed_without_its_zip_prints_again_once_when_the_zip_and_label_arrive()
 {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-late");
    let run = start(&h, "Write one file", "s1").await;
    fake.mem.harness(
        &run,
        EventType::GoalStatus,
        json!({"status": "paused", "phase": "delivering"}),
    );
    fake.mem.set_status(&run, "paused", Some(REASON));
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let api = Arc::new(api(&fake));
    let task = {
        let (api, out) = (api.clone(), out.clone());
        tokio::spawn(async move { follow(&*api, &follow_opts(true, 100_000), Sink(out)).await })
    };
    until_lines(&out, |l| !transitions_of(l, &run).is_empty()).await;
    let first = transitions_of(&lines_of(&out), &run);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(
        first[0]["missing"],
        json!(["run.completed", "zip"]),
        "{first:?}"
    );
    let (id, sha) = fake.mem.deliverable(&run, zip_bytes(2000));
    fake.mem.harness(
        &run,
        EventType::DeliveryReady,
        json!({"artifactId": id, "sha256": sha, "sizeBytes": 2000}),
    );
    fake.mem.harness(
        &run,
        EventType::RunCompleted,
        json!({"status": "paused", "outcome": "reported_done", "label": "Cline reported done"}),
    );
    until_lines(&out, |l| transitions_of(l, &run).len() >= 2).await;
    // A few more reads print nothing more of it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    task.abort();
    let all = transitions_of(&lines_of(&out), &run);
    assert_eq!(all.len(), 2, "printed again once: {all:?}");
    assert_eq!(all[1]["transitionId"], first[0]["transitionId"], "{all:?}");
    assert_eq!(all[1]["zip"]["sha256"], json!(sha), "{all:?}");
    assert_eq!(all[1]["label"], json!("Cline reported done"), "{all:?}");
    assert!(all[1].get("missing").is_none(), "{all:?}");
}

/// MEDIUM 3: a read has a deadline. Against a stand-in that never answers, the stale line comes within `--stale-after` plus one poll,
/// and heartbeats keep their time while a read waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_a_stage_that_never_answers_is_stale_within_the_limit_plus_one_poll() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-hang");
    start(&h, "Write one file", "s1").await;
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let mut opts = follow_opts(true, 100_000);
    opts.interval = Duration::from_millis(200);
    opts.heartbeat = Duration::from_millis(300);
    opts.stale_after = Duration::from_secs(2);
    let api = Arc::new(Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    )));
    let task = {
        let (api, out, opts) = (api.clone(), out.clone(), opts.clone());
        tokio::spawn(async move { follow(&*api, &opts, Sink(out)).await })
    };
    until_lines(&out, |l| !kind(l, "heartbeat").is_empty()).await;
    // From now on no call is answered.
    fake.faults.v1_hang_from.store(
        fake.faults.v1_calls.load(Ordering::SeqCst) + 1,
        Ordering::SeqCst,
    );
    let hung = std::time::Instant::now();
    let beats_before = kind(&lines_of(&out), "heartbeat").len();
    let bound = opts.stale_after + opts.interval + Duration::from_millis(700);
    let code = tokio::time::timeout(bound, task).await;
    let lines = lines_of(&out);
    assert!(
        code.is_ok(),
        "no stale line within {bound:?} after the stage stopped answering: {lines:?}"
    );
    assert_eq!(code.unwrap().unwrap(), 1);
    assert_eq!(kind(&lines, "stale").len(), 1, "{lines:?}");
    assert!(hung.elapsed() <= bound, "{:?}", hung.elapsed());
    let beats = kind(&lines, "heartbeat").len() - beats_before;
    assert!(
        beats >= 4,
        "heartbeats while the read waited: {beats}: {lines:?}"
    );
}

/// LOW (e): the events read of the watch is retried like the GET of the run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_the_events_read_of_the_watch_is_retried_like_the_get() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-events-retry");
    start(&h, "Write one file", "s1").await;
    fake.faults.events_503.store(1, Ordering::SeqCst);
    let (o, lines) = once(&h, "s1").await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert_eq!(kind(&lines, "summary").len(), 1, "{lines:?}");
}

/// LOW (c): `--ack` checks that the id is a transition of that run as the stage answers it before the POST, so a typo uses no slot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_an_ack_of_an_id_that_is_no_transition_of_the_run_is_refused_before_any_post() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-ack-typo");
    let run = start(&h, "Write one file", "s1").await;
    pause(&fake, &run);
    let paused = status_event(&fake, &run, "paused");
    let typo = "01M5A2R7K3000000000000000A";
    let o = ham(
        &h,
        &[
            "watch",
            "--session",
            "s1",
            "--ack",
            &format!("{run}:{typo}"),
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert!(text(&o.stderr).contains(typo), "{}", said(&o));
    assert!(
        fake.mem
            .posts(&format!("/v1/runs/{run}/watch/ack"))
            .is_empty(),
        "no POST for an id that is no transition"
    );
    // The real id is still acknowledged.
    let o = ham(
        &h,
        &[
            "watch",
            "--session",
            "s1",
            "--ack",
            &format!("{run}:{paused}"),
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert_eq!(
        fake.mem.posts(&format!("/v1/runs/{run}/watch/ack")).len(),
        1
    );
}

/// MEDIUM 4: a run that is terminal and settled is not read again by a follow.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_a_terminal_settled_run_is_not_read_again() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-settled");
    let run = start(&h, "Write one file", "s1").await;
    complete(&fake, &run);
    let before = fake.mem.seen().len();
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    assert_eq!(
        follow(&api(&fake), &follow_opts(true, 10), Sink(out.clone())).await,
        1
    );
    let reads = fake
        .mem
        .seen()
        .into_iter()
        .skip(before)
        .filter(|s| s.method == "GET" && s.path == format!("/v1/runs/{run}"))
        .count();
    assert_eq!(reads, 1, "read once in ten cycles: {:?}", lines_of(&out));
    assert_eq!(transitions_of(&lines_of(&out), &run).len(), 1);
}

/// MEDIUM 4 with MEDIUM 2: a terminal run whose transition still names a missing record (a cancel clears a run and no `run.completed`
/// follows) is read for its late records only for a bounded time, 20 settle times after the transition was first seen, then not again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_a_terminal_run_waits_for_late_records_a_bounded_time_then_is_not_read_again() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-late-bound");
    let run = start(&h, "Write one file", "s1").await;
    api(&fake).cancel_run(&run).await.unwrap();
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let mut opts = follow_opts(true, 60);
    opts.interval = Duration::from_millis(25);
    let now_ms = || {
        u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap()
    };
    let start_ms = now_ms();
    assert_eq!(follow(&api(&fake), &opts, Sink(out.clone())).await, 1);
    let ran = Duration::from_millis(now_ms() - start_ms);
    let lines = lines_of(&out);
    let ts = transitions_of(&lines, &run);
    assert_eq!(ts.len(), 1, "{lines:?}");
    assert_eq!(ts[0]["kind"], json!("cleared"), "{lines:?}");
    assert_eq!(ts[0]["missing"], json!(["run.completed"]), "{lines:?}");
    let window = opts.settle * 20;
    let last_read = fake
        .mem
        .seen()
        .into_iter()
        .filter(|s| s.method == "GET" && s.path == format!("/v1/runs/{run}"))
        .map(|s| s.at_ms)
        .max()
        .unwrap();
    let read_until = Duration::from_millis(last_read.saturating_sub(start_ms));
    assert!(ran > window * 3, "the follow ran long enough: {ran:?}");
    assert!(
        read_until < window * 2,
        "the run was read until {read_until:?} of a follow of {ran:?}; the window is {window:?}"
    );
}

/// Review of MEDIUM 1: the owner index can show a run late. A later read lists back to `LIST_LAG_MARGIN_S` before the newest run the
/// previous read listed, so a session run that shows only after newer runs were listed, with an older `createdAt`, is found.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_a_session_run_the_index_shows_late_is_found_within_the_lag_margin() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-lag");
    fake.mem.runs_page.store(1, Ordering::SeqCst);
    let late = start(&h, "Write file a", "s1").await;
    let mut others = Vec::new();
    for p in ["Write file b", "Write file c", "Write file d"] {
        others.push(start(&h, p, "other").await);
    }
    // createdAt a minute apart, the session's run the oldest, all inside the margin of the newest.
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap();
    {
        let mut g = fake.mem.inner.lock().unwrap();
        for (i, id) in std::iter::once(&late).chain(others.iter()).enumerate() {
            let at = now - 240 + 60 * i64::try_from(i).unwrap();
            g.runs.get_mut(id).unwrap().created_at = harness_protocol::common::rfc3339_of_unix(at);
        }
    }
    // The index shows the three newer runs and not yet the session's run.
    fake.mem.freeze_list();
    fake.mem
        .inner
        .lock()
        .unwrap()
        .list_copy
        .as_mut()
        .unwrap()
        .remove(&late);
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let api = Arc::new(api(&fake));
    let task = {
        let (api, out) = (api.clone(), out.clone());
        tokio::spawn(async move { follow(&*api, &follow_opts(true, 100_000), Sink(out)).await })
    };
    until_lines(&out, |l| !kind(l, "heartbeat").is_empty()).await;
    // The index catches up.
    fake.mem.inner.lock().unwrap().list_copy = None;
    until_lines(&out, |l| {
        kind(l, "registered")
            .iter()
            .any(|r| r["registered"]["runId"] == late.as_str())
    })
    .await;
    task.abort();
}

/// Review of MEDIUM 1: a later read reads at most `MAX_LIST_PAGES` pages. When that bound cuts the read short before it reaches the
/// previous read's runs, the next read lists every page, so a session run behind more than that many pages is still found.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_a_session_run_behind_more_pages_than_the_bound_is_found_by_the_next_read() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-cut");
    fake.mem.runs_page.store(1, Ordering::SeqCst);
    // One run before the follow starts, so its first read has a newest run to page back to.
    start(&h, "Write file 0", "other").await;
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let api = Arc::new(api(&fake));
    let task = {
        let (api, out) = (api.clone(), out.clone());
        tokio::spawn(async move { follow(&*api, &follow_opts(true, 100_000), Sink(out)).await })
    };
    until_lines(&out, |l| !kind(l, "heartbeat").is_empty()).await;
    // The list holds nothing new while the runs start, then the session's run and, newer than it, more pages than the bound.
    fake.mem.freeze_list();
    let run = start(&h, "Write file a", "s1").await;
    for i in 0..ham::session_watch::MAX_LIST_PAGES + 2 {
        start(&h, &format!("Write file b{i}"), "other").await;
    }
    // createdAt in the future of the previous read's newest, so no page of the bound reaches back to it.
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap();
    {
        let mut g = fake.mem.inner.lock().unwrap();
        let ids: Vec<String> = g.runs.keys().cloned().collect();
        for id in ids {
            let r = g.runs.get_mut(&id).unwrap();
            if r.run_id >= run {
                r.created_at = harness_protocol::common::rfc3339_of_unix(now + 3600);
            }
        }
        g.list_copy = None;
    }
    until_lines(&out, |l| {
        kind(l, "registered")
            .iter()
            .any(|r| r["registered"]["runId"] == run.as_str())
    })
    .await;
    task.abort();
}

/// Review of MEDIUM 4: one read of a follow reads at most `MAX_RUN_READS` runs of the session, those read longest ago first, so a
/// session of more runs is read in turn: the first read registers `MAX_RUN_READS` of them, a later read the rest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1245_one_read_of_a_follow_reads_at_most_max_run_reads_runs() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1245-run-bound");
    let n = ham::session_watch::MAX_RUN_READS;
    for i in 0..=n {
        start(&h, &format!("Write file {i}"), "s1").await;
    }
    let before = fake.mem.seen().len();
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    assert_eq!(
        follow(&api(&fake), &follow_opts(true, 1), Sink(out.clone())).await,
        1
    );
    let gets = fake
        .mem
        .seen()
        .into_iter()
        .skip(before)
        .filter(|s| {
            s.method == "GET" && s.path.starts_with("/v1/runs/") && s.path.matches('/').count() == 3
        })
        .count();
    assert_eq!(gets, n, "one read reads {n} runs");
    assert_eq!(kind(&lines_of(&out), "registered").len(), n);
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    follow(&api(&fake), &follow_opts(true, 2), Sink(out.clone())).await;
    assert_eq!(
        kind(&lines_of(&out), "registered").len(),
        n + 1,
        "the next read reads the rest"
    );
}
