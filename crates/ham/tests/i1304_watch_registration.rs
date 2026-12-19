//! Issue 1304: a coordinator names its watch session once, in `run.watch_session` of `config.toml`, and every run the client starts joins
//! it at acceptance, against the stand-in stage (the real control-api handler). A start without `--session` sends `watchSession` with the
//! setting's value and the stage keeps it on the run; `--session` on the line wins; the start's own line names the session the run joined
//! (`watchSession` in `--json`, one line on standard error in the plain form); a start without either sends what it sent before.
//! `ham watch --session` then reports what needs the coordinator: a run that ended before any watch of the session started, a run held for
//! another run, a stalled run and a run that completed without its zip, each with a notice that says what to do next and, for the last,
//! that it is a blocker. A notice keeps one key per run and transition until it is acknowledged, and a second acknowledgment records
//! nothing new.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::https::HttpsPlane;
use ham::session_watch::{SessionWatchOptions, follow};
use ham::sigv4::Signer;
use harness_protocol::envelope::{EventType, Payload};
use home::{Home, ham, json_lines, text};
use serde_json::{Value, json};
use std::io::Write;
use std::process::Output;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{Fake, REGION, creds};

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        text(&o.stdout),
        text(&o.stderr)
    )
}

fn kind<'a>(lines: &'a [Value], k: &str) -> Vec<&'a Value> {
    lines.iter().filter(|l| l.get(k).is_some()).collect()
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

async fn once(h: &Home, session: &str) -> (Output, Vec<Value>) {
    let o = ham(h, &["watch", "--session", session, "--once", "--json"]).await;
    let lines = json_lines(&o);
    (o, lines)
}

fn home_with_setting(fake: &Fake, label: &str) -> Home {
    let h = home::home(fake, label);
    let path = h.config.join("ham/config.toml");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("configVersion = 1\n[run]\nwatch_session = \"fleet-a\"\n");
    std::fs::write(&path, text).unwrap();
    h
}

const START: [&str; 6] = [
    "--s3-only",
    "--direct",
    "--model",
    support::MODEL,
    "--no-rules",
    "--no-follow",
];

/// A start as a script makes it: `extra` after the fixed options. Returns the output.
async fn start_with(h: &Home, prompt: &str, extra: &[&str]) -> Output {
    let mut args = vec![prompt];
    args.extend(START);
    args.extend(extra);
    ham(h, &args).await
}

fn run_id_of(o: &Output) -> String {
    assert_eq!(o.status.code(), Some(10), "{}", said(o));
    let line = json_lines(o)
        .into_iter()
        .find(|l| l["runId"].is_string())
        .unwrap_or_else(|| panic!("no start line: {}", said(o)));
    line["runId"].as_str().unwrap().to_string()
}

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 2,
        base: Duration::from_millis(5),
    })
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

// ---- (a) registration at acceptance -------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1304_a_start_with_the_setting_and_no_session_registers_the_run_and_names_the_session() {
    let fake = Fake::start().await;
    let h = home_with_setting(&fake, "i1304-setting");
    let o = start_with(&h, "Write one file", &["--json"]).await;
    let run = run_id_of(&o);
    let sent = fake.mem.posts("/v1/direct/runs");
    let body: Value = serde_json::from_slice(&sent.last().unwrap().body).unwrap();
    assert_eq!(body["watchSession"], json!("fleet-a"), "{body}");
    assert_eq!(
        fake.mem.stored_request_of(&run)["watchSession"],
        json!("fleet-a")
    );
    let detail = api(&fake).get_run(&run).await.unwrap();
    assert_eq!(detail.summary.watch_session.as_deref(), Some("fleet-a"));
    // The start line says which session the run joined, and from which layer.
    let line = json_lines(&o)
        .into_iter()
        .find(|l| l["runId"].is_string())
        .unwrap();
    assert_eq!(line["watchSession"], json!("fleet-a"), "{line}");
    assert_eq!(line["watchSessionSource"], json!("file"), "{line}");
    // The plain start names it on standard error; standard output keeps its one line.
    let o = start_with(&h, "Write another file", &[]).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    assert!(text(&o.stdout).starts_with("started run "), "{}", said(&o));
    assert_eq!(text(&o.stdout).lines().count(), 1, "{}", said(&o));
    assert!(
        text(&o.stderr).contains(
            "ham: the run joined watch session fleet-a (run.watch_session); ham watch --session fleet-a reports it"
        ),
        "{}",
        said(&o)
    );
    // The watch of the session finds both runs at its first read.
    let (o, lines) = once(&h, "fleet-a").await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert_eq!(kind(&lines, "registered").len(), 2, "{lines:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1304_session_on_the_line_wins_and_a_start_without_either_is_unchanged() {
    let fake = Fake::start().await;
    let h = home_with_setting(&fake, "i1304-flag");
    let o = start_with(&h, "Write one file", &["--session", "s2", "--json"]).await;
    let run = run_id_of(&o);
    assert_eq!(
        fake.mem.stored_request_of(&run)["watchSession"],
        json!("s2")
    );
    let line = json_lines(&o)
        .into_iter()
        .find(|l| l["runId"].is_string())
        .unwrap();
    assert_eq!(line["watchSession"], json!("s2"), "{line}");
    assert_eq!(line["watchSessionSource"], json!("flag"), "{line}");
    // Guard, green on the base too: no setting and no --session send no member, and the start line names no session.
    let plain = home::home(&fake, "i1304-plain");
    let o = start_with(&plain, "Write one file", &["--json"]).await;
    let run = run_id_of(&o);
    let body: Value =
        serde_json::from_slice(&fake.mem.posts("/v1/direct/runs").last().unwrap().body).unwrap();
    assert!(body.get("watchSession").is_none(), "{body}");
    assert!(
        fake.mem
            .stored_request_of(&run)
            .get("watchSession")
            .is_none()
    );
    let line = json_lines(&o)
        .into_iter()
        .find(|l| l["runId"].is_string())
        .unwrap();
    assert!(line.get("watchSession").is_none(), "{line}");
    let o = start_with(&plain, "Write one file", &[]).await;
    assert!(!text(&o.stderr).contains("watch session"), "{}", said(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1304_a_bad_name_in_the_setting_stops_the_start_with_the_rule() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1304-bad");
    let path = h.config.join("ham/config.toml");
    let mut text_now = std::fs::read_to_string(&path).unwrap();
    text_now.push_str("configVersion = 1\n[run]\nwatch_session = \"Fleet/A\"\n");
    std::fs::write(&path, text_now).unwrap();
    let o = start_with(&h, "Write one file", &[]).await;
    assert_ne!(o.status.code(), Some(10), "{}", said(&o));
    let err = text(&o.stderr);
    assert!(
        err.contains("run.watch_session") && err.contains("a session name is 1 to 64"),
        "{err}"
    );
    assert!(
        fake.mem.posts("/v1/direct/runs").is_empty(),
        "nothing was sent"
    );
    // `ham config set` refuses it with the same rule.
    let other = home::home(&fake, "i1304-set");
    let o = ham(&other, &["config", "set", "run.watch_session", "Fleet/A"]).await;
    assert_ne!(o.status.code(), Some(0), "{}", said(&o));
    assert!(
        text(&o.stderr).contains("a session name is 1 to 64"),
        "{}",
        said(&o)
    );
}

// ---- (b) notices, (c) one key each ---------------------------------------------------------------------------------------------------

/// A run of the session started with `--session s1`.
async fn session_run(h: &Home, prompt: &str) -> String {
    run_id_of(&start_with(h, prompt, &["--session", "s1", "--json"]).await)
}

fn transition_of<'a>(lines: &'a [Value], run: &str) -> &'a Value {
    lines
        .iter()
        .find(|l| l["transition"]["runId"] == run)
        .map(|l| &l["transition"])
        .unwrap_or_else(|| panic!("no transition of {run}: {lines:?}"))
}

/// A stalled run that delivered its work: the status, the zip and `run.completed`.
fn stall(fake: &Fake, run: &str) {
    fake.mem.harness(
        run,
        EventType::GoalStatus,
        json!({"status": "stalled", "phase": "delivering"}),
    );
    let (id, sha) = fake.mem.deliverable(run, support::zip_bytes(2000));
    fake.mem.harness(
        run,
        EventType::DeliveryReady,
        json!({"artifactId": id, "sha256": sha, "sizeBytes": 2000}),
    );
    fake.mem
        .harness(run, EventType::RunCompleted, json!({"status": "stalled"}));
    fake.mem
        .set_status(run, "stalled", Some("stall: no file changed in 20 minutes"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1304_a_run_that_ended_before_any_watch_started_is_reported_at_the_first_read() {
    // The transition itself is a guard (green on the base): no watch of the session ever ran before the run ended.
    let fake = Fake::start().await;
    let h = home_with_setting(&fake, "i1304-before");
    let run = run_id_of(&start_with(&h, "Write one file", &["--json"]).await);
    fake.mem.complete_run(&run, true).unwrap();
    fake.mem.finish_run(&run);
    let (o, lines) = once(&h, "fleet-a").await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let t = transition_of(&lines, &run);
    assert_eq!(t["kind"], json!("complete"), "{t}");
    assert_eq!(
        t["transitionId"],
        json!(status_event(&fake, &run, "complete")),
        "{t}"
    );
    assert_eq!(t["notice"]["readiness"], json!("ready"), "{t}");
    let tid = t["transitionId"].as_str().unwrap();
    assert_eq!(t["key"], json!(format!("{run}:{tid}")), "{t}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1304_held_stalled_and_zipless_runs_each_give_their_notice() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1304-notices");
    // The stand-in holds a run only with its hold machine on.
    fake.mem.inner.lock().unwrap().update_queue = true;
    let parent = session_run(&h, "Write the parent").await;
    let after = ["--after", parent.as_str(), "--session", "s1", "--json"];
    let held = run_id_of(&start_with(&h, "Write the child", &after).await);
    let stalled = session_run(&h, "Write a stalled file").await;
    stall(&fake, &stalled);
    let zipless = session_run(&h, "Write a file with no zip").await;
    fake.mem.complete_run(&zipless, false);
    fake.mem.finish_run(&zipless);
    let (o, lines) = once(&h, "s1").await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let t = transition_of(&lines, &held);
    assert_eq!(t["kind"], json!("held"), "{t}");
    assert_eq!(t["notice"]["readiness"], json!("not_ready"), "{t}");
    assert!(
        t["notice"]["text"].as_str().unwrap().contains(&parent),
        "{t}"
    );
    let t = transition_of(&lines, &stalled);
    assert_eq!(t["kind"], json!("stalled"), "{t}");
    assert_eq!(t["notice"]["readiness"], json!("blocker"), "{t}");
    let resume = format!("ham resume {stalled}");
    assert!(
        t["notice"]["text"].as_str().unwrap().contains(&resume),
        "{t}"
    );
    // A read that does not wait gives the zip-less run as it is: its zip may still come, so it is not a blocker yet.
    let t = transition_of(&lines, &zipless);
    assert_eq!(t["missing"], json!(["zip"]), "{t}");
    assert_eq!(t["notice"]["readiness"], json!("not_ready"), "{t}");
    // A follow holds it back for its settle time, then prints it as a blocker.
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let opts = SessionWatchOptions {
        session: "s1".into(),
        json: true,
        interval: Duration::from_millis(20),
        heartbeat: Duration::from_secs(30),
        stale_after: Duration::from_secs(30),
        settle: Duration::from_millis(200),
        max_cycles: Some(40),
        no_progress_after: None,
    };
    assert_eq!(follow(&api(&fake), &opts, Sink(out.clone())).await, 1);
    let printed: Vec<Value> = String::from_utf8(out.lock().unwrap().clone())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let t = transition_of(&printed, &zipless);
    assert_eq!(t["notice"]["readiness"], json!("blocker"), "{t}");
    assert!(
        t["notice"]["text"]
            .as_str()
            .unwrap()
            .contains("without a zip"),
        "{t}"
    );
    // The plain line of `--once` says the same, without a word that certifies a result.
    let o = ham(&h, &["watch", "--session", "s1", "--once"]).await;
    let out = text(&o.stdout);
    assert!(out.contains("; blocker: "), "{out}");
    assert!(out.contains("; not ready: "), "{out}");
    for word in ["verified", "certified", "approved"] {
        assert!(!out.to_lowercase().contains(word), "{word}: {out}");
    }
}

async fn oldest_key(h: &Home) -> String {
    let o = ham(h, &["watch", "--session", "s1", "--oldest", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let lines = json_lines(&o);
    assert_eq!(lines.len(), 1, "{lines:?}");
    match lines[0]["transition"]["key"].as_str() {
        Some(k) => k.to_string(),
        None => panic!("no key: {lines:?}"),
    }
}

async fn ack_key(h: &Home, key: &str) -> Value {
    let o = ham(h, &["watch", "--session", "s1", "--ack", key, "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    json_lines(&o).remove(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1304_a_lost_ack_gives_the_same_key_again_and_an_ack_moves_to_the_next() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1304-keys");
    let a = session_run(&h, "Write file a").await;
    let b = session_run(&h, "Write file b").await;
    for run in [&a, &b] {
        fake.mem.complete_run(run, true).unwrap();
        fake.mem.finish_run(run);
    }
    // Two reads with no acknowledgment between them (the acknowledgment was lost): the same key.
    let first = oldest_key(&h).await;
    assert_eq!(oldest_key(&h).await, first);
    assert!(first.starts_with(&format!("{a}:")), "{first}");
    assert_eq!(ack_key(&h, &first).await["ack"]["recorded"], json!(true));
    let next = oldest_key(&h).await;
    assert_ne!(next, first);
    assert!(next.starts_with(&format!("{b}:")), "{next}");
    // A second acknowledgment of the same key records nothing new and the run's acknowledgments stay as they were.
    assert_eq!(ack_key(&h, &first).await["ack"]["recorded"], json!(false));
    let acks = api(&fake).get_run(&a).await.unwrap().summary.watch_acks;
    assert_eq!(acks.len(), 1, "{acks:?}");
    assert_eq!(oldest_key(&h).await, next);
}

/// Guard, green on the base too: a session whose transitions were all acknowledged prints its run and the counts, and no transition.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1304_guard_a_session_whose_transitions_were_all_acknowledged_prints_no_transition() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1304-acked");
    let run = session_run(&h, "Write one file").await;
    fake.mem.complete_run(&run, true).unwrap();
    fake.mem.finish_run(&run);
    let tid = status_event(&fake, &run, "complete");
    let o = ham(
        &h,
        &["watch", "--session", "s1", "--ack", &format!("{run}:{tid}")],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let o = ham(&h, &["watch", "--session", "s1", "--once"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let want = format!(
        "session s1: run {run} is in the session (complete)\nsession s1: 1 run, 0 open, 0 outstanding transitions\n"
    );
    assert_eq!(text(&o.stdout), want, "{}", said(&o));
}

/// Review of issue 1304: a stage that predates session watches refuses a start whose session the setting named. The words say which key
/// named it and how to start without it, since the start line carried no `--session` to drop; nothing is sent again without the member.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1304_an_older_stage_names_the_setting_that_put_the_run_in_a_session() {
    let fake = Fake::start().await;
    fake.faults
        .predates_watch_session
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let h = home_with_setting(&fake, "i1304-older");
    let o = start_with(&h, "Write one file", &[]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let err = text(&o.stderr);
    assert!(err.contains("predates session watches"), "{err}");
    assert!(
        err.contains("run.watch_session") && err.contains("ham config unset run.watch_session"),
        "{err}"
    );
    assert_eq!(fake.mem.posts("/v1/direct/runs").len(), 1, "not sent again");
    // A start that named the session with --session keeps the words of before: the line names no setting.
    let plain = home::home(&fake, "i1304-older-flag");
    let o = start_with(&plain, "Write one file", &["--session", "s1"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert!(
        !text(&o.stderr).contains("run.watch_session"),
        "{}",
        said(&o)
    );
}

/// Review of issue 1304: a run that ended without its zip an hour before the watch started is a blocker at the watch's first read, which
/// does not wait: the watch judges the status by the age of its record (the ULID's time), not by when it first saw it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1304_a_zipless_run_that_ended_long_before_the_watch_is_a_blocker_at_once() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1304-old");
    let run = session_run(&h, "Write a file with no zip").await;
    let hour_ago = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        - 3_600_000;
    let old_id = ham_core::messages::ulid_from(hour_ago, [7; 10]);
    fake.mem
        .harness(&run, EventType::GoalStatus, json!({"status": "complete"}));
    {
        let mut g = fake.mem.inner.lock().unwrap();
        let e = g.events.iter_mut().rev().find(|e| e.run_id == run).unwrap();
        e.event_id = old_id.clone();
    }
    fake.mem.finish_run(&run);
    let (o, lines) = once(&h, "s1").await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let t = transition_of(&lines, &run);
    assert_eq!(t["transitionId"], json!(old_id), "{t}");
    assert_eq!(t["notice"]["readiness"], json!("blocker"), "{t}");
}
