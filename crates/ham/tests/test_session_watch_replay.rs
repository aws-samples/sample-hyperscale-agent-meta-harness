//! Issue 1251: `ham watch --session <name> --oldest`, the waiter of a coordinator. On the stand-in stage (the real control-api handler)
//! with five runs of one session, a call prints the oldest outstanding transition (by its id, a ULID) as one line and exits 0; a call
//! before its `--ack` prints the same id again, a call after it the next oldest, so nothing has to be armed again: a result from before
//! the call comes at once, three runs that end within one read come one per call, and a pause while no call runs comes with the next
//! call. The calls send only GETs and the POST of `--ack`, and an acknowledgment changes nothing on the stage but the run's `watchAcks`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::backends::{Backends, BoxBuild};
use ham::http::{ControlPlane, Response, TransportError};
use ham::https::HttpsPlane;
use ham::session_watch::{SessionWatchOptions, oldest};
use ham::sigv4::Signer;
use ham_core::backends::BackendDef;
use ham_core::command::parse;
use ham_core::config::Config;
use harness_protocol::envelope::{EventType, Payload};
use home::{Home, ham, json_lines, text};
use serde_json::{Value, json};
use std::process::{Output, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::{Fake, REGION, creds, zip_bytes};
use tokio::io::{AsyncBufReadExt, BufReader};

// `said`, `start`, `status_event`, `pause`, `complete`, `kind` and `only_reads_and_acks` are copies of those of `aws_session_watch.rs`
// (issue 1245); `pause` and `complete` return nothing here.

const REASON: &str = "total_time: the run used the 24 hours it was given";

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
fn pause(fake: &Fake, run: &str) {
    fake.mem.harness(
        run,
        EventType::GoalStatus,
        json!({"status": "paused", "phase": "delivering"}),
    );
    let (id, sha) = fake.mem.deliverable(run, zip_bytes(2000));
    fake.mem.harness(
        run,
        EventType::DeliveryReady,
        json!({"artifactId": id, "sha256": sha, "sizeBytes": 2000}),
    );
    fake.mem
        .harness(run, EventType::RunCompleted, json!({"status": "paused"}));
    fake.mem.set_status(run, "paused", Some(REASON));
}

fn complete(fake: &Fake, run: &str) {
    fake.mem.complete_run(run, true).unwrap();
    fake.mem.finish_run(run);
}

fn kind<'a>(lines: &'a [Value], k: &str) -> Vec<&'a Value> {
    lines.iter().filter(|l| l.get(k).is_some()).collect()
}

/// Every request after `after` is a GET, but the POST of `--ack`: the watch accepts, resumes, downloads and answers nothing.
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

/// A `ham watch --session s1 --oldest --json` call left running: its stdout lines as they come, read by a task into `lines`.
struct Running {
    child: tokio::process::Child,
    lines: Arc<Mutex<Vec<Value>>>,
    reader: tokio::task::JoinHandle<()>,
}

fn spawn_oldest(h: &Home, extra: &[&str]) -> Running {
    let mut args = vec!["watch", "--session", "s1", "--oldest", "--json"];
    args.extend_from_slice(extra);
    let mut child = home::command(h, &args, &[])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let stdout = child.stdout.take().unwrap();
    let reader = {
        let lines = lines.clone();
        tokio::spawn(async move {
            let mut r = BufReader::new(stdout).lines();
            while let Ok(Some(l)) = r.next_line().await {
                lines
                    .lock()
                    .unwrap()
                    .push(serde_json::from_str(&l).unwrap_or_else(|_| json!({"plain": l})));
            }
        })
    };
    Running {
        child,
        lines,
        reader,
    }
}

impl Running {
    fn now(&self) -> Vec<Value> {
        self.lines.lock().unwrap().clone()
    }

    /// Waits until `seen` holds for the lines so far, at most 30 s.
    async fn until(&self, seen: impl Fn(&[Value]) -> bool) {
        for _ in 0..3000 {
            if seen(&self.now()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "the call never printed what the test waits for: {:?}",
            self.now()
        );
    }

    /// The exit code, within `bound`, and every line.
    async fn end(mut self, bound: Duration) -> (Option<i32>, Vec<Value>) {
        let status = tokio::time::timeout(bound, self.child.wait()).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), self.reader).await;
        let lines = self.lines.lock().unwrap().clone();
        let status =
            status.unwrap_or_else(|_| panic!("the call did not end within {bound:?}: {lines:?}"));
        (status.unwrap().code(), lines)
    }
}

/// One `ham watch --session s1 --oldest --json` call: exit 0 and exactly one line, a transition of the session. Returns its body.
async fn oldest_call(h: &Home) -> Value {
    let o = ham(h, &["watch", "--session", "s1", "--oldest", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let lines = json_lines(&o);
    assert_eq!(
        text(&o.stdout).lines().count(),
        1,
        "one line per call: {}",
        said(&o)
    );
    assert_eq!(lines[0]["session"], json!("s1"), "{}", said(&o));
    assert!(lines[0]["transition"].is_object(), "{}", said(&o));
    lines[0]["transition"].clone()
}

async fn ack(h: &Home, run: &str, id: &str) {
    let o = ham(
        h,
        &["watch", "--session", "s1", "--ack", &format!("{run}:{id}")],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
}

/// What the stage holds of every run, without its `watchAcks`, and the number of events: an acknowledgment changes nothing of it.
fn stage_without_acks(fake: &Fake) -> (Vec<Value>, usize) {
    let g = fake.mem.inner.lock().unwrap();
    let runs = g
        .runs
        .values()
        .map(|r| {
            let mut v = serde_json::to_value(r).unwrap();
            if let Some(o) = v.as_object_mut() {
                o.remove("watchAcks");
            }
            v
        })
        .collect();
    (runs, g.events.len())
}

fn acks_of(fake: &Fake, run: &str) -> Vec<String> {
    fake.mem.inner.lock().unwrap().runs[run].watch_acks.clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1251_five_runs_are_collected_one_call_each_with_replay_until_the_ack() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1251-replay");
    let mut runs = Vec::new();
    for i in 0..5 {
        runs.push(start(&h, &format!("Write file {i}"), "s1").await);
    }
    let seen_before = fake.mem.seen().len();
    // (a) A run that completed before the call: the call returns it at once.
    complete(&fake, &runs[0]);
    let a = status_event(&fake, &runs[0], "complete");
    let t = oldest_call(&h).await;
    assert_eq!(
        (
            t["runId"].clone(),
            t["transitionId"].clone(),
            t["kind"].clone()
        ),
        (json!(runs[0]), json!(a), json!("complete")),
        "{t}"
    );
    assert!(t["zip"]["sha256"].is_string(), "{t}");
    // (c) Before the --ack the next call replays the same id.
    let again = oldest_call(&h).await;
    assert_eq!(again["transitionId"], json!(a), "{again}");
    // (d) Three runs end within one read; the calls return them oldest first, one per call, each after the --ack of the one before.
    complete(&fake, &runs[1]);
    complete(&fake, &runs[2]);
    complete(&fake, &runs[3]);
    let ends: Vec<String> = runs[1..4]
        .iter()
        .map(|r| status_event(&fake, r, "complete"))
        .collect();
    assert!(ends[0] < ends[1] && ends[1] < ends[2], "{ends:?}");
    // (f) The acknowledgment records receipt only: the stage holds the same runs and events but for watchAcks.
    let before = stage_without_acks(&fake);
    ack(&h, &runs[0], &a).await;
    assert_eq!(stage_without_acks(&fake), before);
    assert_eq!(acks_of(&fake, &runs[0]), vec![a.clone()]);
    for (i, want) in ends.iter().enumerate() {
        let run = &runs[1 + i];
        let t = oldest_call(&h).await;
        assert_eq!(
            (t["runId"].clone(), t["transitionId"].clone()),
            (json!(run), json!(want)),
            "call {i}: {t}"
        );
        // A second call before the --ack: the same id.
        let t = oldest_call(&h).await;
        assert_eq!(t["transitionId"], json!(want), "replay {i}: {t}");
        ack(&h, run, want).await;
    }
    // (e) The last run pauses while no call runs: the next call returns the pause.
    pause(&fake, &runs[4]);
    let p = status_event(&fake, &runs[4], "paused");
    let t = oldest_call(&h).await;
    assert_eq!(
        (
            t["runId"].clone(),
            t["transitionId"].clone(),
            t["kind"].clone()
        ),
        (json!(runs[4]), json!(p), json!("paused")),
        "{t}"
    );
    ack(&h, &runs[4], &p).await;
    // Every transition was collected: nothing is outstanding, and no call armed anything again.
    let o = ham(&h, &["watch", "--session", "s1", "--once", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let lines = json_lines(&o);
    assert!(kind(&lines, "transition").is_empty(), "{lines:?}");
    assert_eq!(
        kind(&lines, "summary")[0]["summary"]["outstanding"],
        json!(0),
        "{lines:?}"
    );
    // (f) Only GETs and the five POSTs of --ack.
    only_reads_and_acks(&fake, seen_before);
    let posts = fake
        .mem
        .seen()
        .iter()
        .skip(seen_before)
        .filter(|s| s.method == "POST")
        .count();
    assert_eq!(posts, 5, "the five --ack calls and nothing else");
}

/// (b) With nothing outstanding the call waits, with heartbeats, and returns the run that completes while it waits: that one transition
/// as its last line, exit 0. Before any run carries the session the heartbeat says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1251_a_call_with_nothing_outstanding_waits_and_returns_what_comes() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1251-wait");
    let call = spawn_oldest(&h, &["--heartbeat", "1"]);
    call.until(|l| {
        kind(l, "heartbeat")
            .iter()
            .any(|b| b["heartbeat"]["runs"] == json!(0))
    })
    .await;
    let mut runs = Vec::new();
    for i in 0..5 {
        runs.push(start(&h, &format!("Write file {i}"), "s1").await);
    }
    let seen_before = fake.mem.seen().len();
    call.until(|l| {
        kind(l, "heartbeat")
            .iter()
            .any(|b| b["heartbeat"]["runs"] == json!(5))
    })
    .await;
    assert!(
        kind(&call.now(), "transition").is_empty(),
        "{:?}",
        call.now()
    );
    complete(&fake, &runs[3]);
    let want = status_event(&fake, &runs[3], "complete");
    let (code, lines) = call.end(Duration::from_secs(30)).await;
    assert_eq!(code, Some(0), "{lines:?}");
    let ts = kind(&lines, "transition");
    assert_eq!(ts.len(), 1, "one transition and no second: {lines:?}");
    assert_eq!(
        (
            ts[0]["transition"]["runId"].clone(),
            ts[0]["transition"]["transitionId"].clone()
        ),
        (json!(runs[3]), json!(want)),
        "{lines:?}"
    );
    assert!(
        lines.last().unwrap().get("transition").is_some(),
        "the transition is the last line: {lines:?}"
    );
    // (f) A call acknowledges nothing: only GETs, and the stage holds no acknowledgment.
    only_reads_and_acks(&fake, seen_before);
    assert!(
        fake.mem
            .seen()
            .iter()
            .skip(seen_before)
            .all(|s| s.method == "GET"),
        "a call sends only GETs"
    );
    assert!(acks_of(&fake, &runs[3]).is_empty());
}

/// (g) A stage that stops answering ends the call with the stale line and exit 1 within `--stale-after` plus one wait between reads (5 s),
/// and no transition.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1251_a_stage_that_stops_answering_ends_the_call_stale() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1251-stale");
    for i in 0..5 {
        start(&h, &format!("Write file {i}"), "s1").await;
    }
    let call = spawn_oldest(&h, &["--heartbeat", "1", "--stale-after", "7"]);
    call.until(|l| !kind(l, "heartbeat").is_empty()).await;
    fake.faults.v1_hang_from.store(
        fake.faults.v1_calls.load(Ordering::SeqCst) + 1,
        Ordering::SeqCst,
    );
    let hung = Instant::now();
    let bound = Duration::from_secs(7 + 5) + Duration::from_millis(1500);
    let (code, lines) = call.end(bound).await;
    assert_eq!(code, Some(1), "{lines:?}");
    assert!(hung.elapsed() <= bound, "{:?}", hung.elapsed());
    assert_eq!(kind(&lines, "stale").len(), 1, "{lines:?}");
    assert!(kind(&lines, "transition").is_empty(), "{lines:?}");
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

/// A writer the in-process call prints into.
struct Sink(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Sink {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Review of issue 1251: the replay holds when an older transition still waits for its records. Run a's status came first, its zip and
/// `run.completed` not yet; run b then completed with every record. The call does not print b's newer transition ahead of a's: it waits
/// for a's records (or its settle time) and prints a's, so the next call, before any `--ack`, prints that same id and not another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1251_a_newer_settled_transition_does_not_jump_an_older_one_that_waits() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1251-older-waits");
    let a = start(&h, "Write file a", "s1").await;
    let b = start(&h, "Write file b", "s1").await;
    fake.mem.harness(
        &a,
        EventType::GoalStatus,
        json!({"status": "complete", "phase": "delivering"}),
    );
    let older = status_event(&fake, &a, "complete");
    complete(&fake, &b);
    assert!(older < status_event(&fake, &b, "complete"));
    let o = SessionWatchOptions {
        session: "s1".into(),
        json: true,
        interval: Duration::from_millis(20),
        heartbeat: Duration::from_secs(60),
        stale_after: Duration::from_secs(60),
        settle: Duration::from_secs(20),
        max_cycles: Some(1000),
        no_progress_after: None,
    };
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let task = {
        let (api, out, o) = (Arc::new(api(&fake)), out.clone(), o.clone());
        tokio::spawn(async move { oldest(&*api, &o, Sink(out)).await })
    };
    // Several reads while a's records have not come.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let early: Vec<Value> = String::from_utf8(out.lock().unwrap().clone())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(
        kind(&early, "transition").is_empty(),
        "a newer transition went out while an older one waited: {early:?}"
    );
    // a's records come; the call prints a's transition.
    let (art, sha) = fake.mem.deliverable(&a, zip_bytes(2000));
    fake.mem.harness(
        &a,
        EventType::DeliveryReady,
        json!({"artifactId": art, "sha256": sha, "sizeBytes": 2000}),
    );
    fake.mem
        .harness(&a, EventType::RunCompleted, json!({"status": "complete"}));
    let code = tokio::time::timeout(Duration::from_secs(20), task)
        .await
        .unwrap()
        .unwrap();
    let lines: Vec<Value> = String::from_utf8(out.lock().unwrap().clone())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(code, 0, "{lines:?}");
    let ts = kind(&lines, "transition");
    assert_eq!(ts.len(), 1, "{lines:?}");
    assert_eq!(
        ts[0]["transition"]["transitionId"],
        json!(older),
        "{lines:?}"
    );
    // The next call, before any --ack, replays it.
    let t = oldest_call(&h).await;
    assert_eq!(t["transitionId"], json!(older), "{t}");
}

/// Review of issue 1251: with more runs than one read takes (`MAX_RUN_READS`), the call picks only after it has read every run the list
/// names. The run the first read leaves out (the newest run id) holds the oldest transition; a newer one of a run the first read takes
/// does not go out ahead of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1251_a_run_the_first_read_leaves_out_is_read_before_the_pick() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1251-run-bound");
    let n = ham::session_watch::MAX_RUN_READS;
    let mut runs = Vec::new();
    for i in 0..=n {
        runs.push(start(&h, &format!("Write file {i}"), "s1").await);
    }
    runs.sort();
    let last = runs[n].clone();
    complete(&fake, &last);
    complete(&fake, &runs[0]);
    let older = status_event(&fake, &last, "complete");
    assert!(older < status_event(&fake, &runs[0], "complete"));
    let o = SessionWatchOptions {
        session: "s1".into(),
        json: true,
        interval: Duration::from_millis(20),
        heartbeat: Duration::from_secs(60),
        stale_after: Duration::from_secs(60),
        settle: Duration::from_secs(20),
        max_cycles: Some(50),
        no_progress_after: None,
    };
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let code = tokio::time::timeout(
        Duration::from_secs(30),
        oldest(&api(&fake), &o, Sink(out.clone())),
    )
    .await
    .unwrap();
    let lines: Vec<Value> = String::from_utf8(out.lock().unwrap().clone())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(code, 0, "{lines:?}");
    let ts = kind(&lines, "transition");
    assert_eq!(ts.len(), 1, "{lines:?}");
    assert_eq!(
        (
            ts[0]["transition"]["runId"].clone(),
            ts[0]["transition"]["transitionId"].clone()
        ),
        (json!(last), json!(older)),
        "{lines:?}"
    );
}

// ---- in process: what the coverage build counts ---------------------------------------------------------------------------------------
// A spawned `ham` is not counted by the coverage build, so these tests call `oldest` and the dispatch of the command line here.

/// The JSON lines a call printed into `out`.
fn printed(out: &Arc<Mutex<Vec<u8>>>) -> Vec<Value> {
    String::from_utf8(out.lock().unwrap().clone())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// `--oldest` after a read that failed reads again: the first read of the run is answered 500 on both of its tries, so the whole read
/// fails before the stale time, and the next read prints the run's transition and ends the call with 0.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1251_cov_oldest_reads_again_after_a_read_that_failed() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1251-cov-retry");
    let run = start(&h, "Write file a", "s1").await;
    complete(&fake, &run);
    // Both tries of the first read of the run (`api` tries twice).
    fake.faults.run_get_500.store(2, Ordering::SeqCst);
    let o = SessionWatchOptions {
        session: "s1".into(),
        json: true,
        interval: Duration::from_millis(20),
        heartbeat: Duration::from_secs(60),
        stale_after: Duration::from_secs(60),
        settle: Duration::from_secs(20),
        max_cycles: Some(50),
        no_progress_after: None,
    };
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let code = tokio::time::timeout(
        Duration::from_secs(30),
        oldest(&api(&fake), &o, Sink(out.clone())),
    )
    .await
    .unwrap();
    let lines = printed(&out);
    assert_eq!(code, 0, "{lines:?}");
    assert_eq!(
        fake.faults.run_get_500.load(Ordering::SeqCst),
        0,
        "the first read failed"
    );
    assert!(kind(&lines, "stale").is_empty(), "{lines:?}");
    let ts = kind(&lines, "transition");
    assert_eq!(ts.len(), 1, "{lines:?}");
    assert_eq!(ts[0]["transition"]["runId"], json!(run), "{lines:?}");
}

/// A stage that refuses every call at once, before any answer.
#[derive(Debug)]
struct Refusing;

const REFUSED: &str = "this stand-in stage refuses every call";

impl ControlPlane for Refusing {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused(REFUSED.into()))
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused(REFUSED.into()))
    }
}

/// `--oldest` after a read that failed once the stale time has passed: the stale line with the read's error, and 1. One cycle only, so the
/// stale line can come only from the arm of the failed read: without it the call would end at its cycle bound with no line.
#[tokio::test]
async fn i1251_cov_oldest_after_a_read_that_failed_past_the_stale_time_ends_stale() {
    let o = SessionWatchOptions {
        session: "s1".into(),
        json: true,
        interval: Duration::from_millis(20),
        heartbeat: Duration::from_secs(60),
        stale_after: Duration::ZERO,
        settle: Duration::from_secs(20),
        max_cycles: Some(1),
        no_progress_after: None,
    };
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let api = Api::new(Arc::new(Refusing));
    let code = tokio::time::timeout(Duration::from_secs(10), oldest(&api, &o, Sink(out.clone())))
        .await
        .unwrap();
    let lines = printed(&out);
    assert_eq!(code, 1, "{lines:?}");
    let stale = kind(&lines, "stale");
    assert_eq!((stale.len(), lines.len()), (1, 1), "{lines:?}");
    let error = stale[0]["stale"]["error"].as_str().unwrap();
    assert!(
        error.starts_with("the list of runs could not be read: ") && error.contains(REFUSED),
        "{error}"
    );
    assert_eq!(
        stale[0]["stale"]["lastCompleteRead"],
        Value::Null,
        "{lines:?}"
    );
}

/// `ham watch --session s1` without `--once`, `--oldest` or `--ack`, through the dispatch of the command line in process: a follow. The
/// session holds a settled transition, so `--oldest` or `--once` would have returned 0 on the first read; a follow never returns 0 and ends
/// stale with 1 once the stage stops answering. It sends only reads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1251_cov_a_plain_session_watch_is_dispatched_to_the_follow() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1251-cov-follow");
    let run = start(&h, "Write file a", "s1").await;
    complete(&fake, &run);
    let endpoint = fake.endpoint.clone();
    let factory = move |_d: BackendDef| -> BoxBuild<HttpsPlane> {
        let endpoint = endpoint.clone();
        Box::pin(
            async move { Ok(HttpsPlane::new(&endpoint, Signer::new(REGION, creds())).unwrap()) },
        )
    };
    let defs = vec![BackendDef {
        alias: ham_core::backends::DEFAULT_ALIAS.into(),
        api_endpoint: Some(fake.endpoint.clone()),
        region: Some(REGION.into()),
        aws_profile: None,
        customer_content: false,
    }];
    let api = Api::new(Arc::new(
        Backends::connect(defs, None, factory).await.unwrap(),
    ));
    let inv = parse(&[
        "watch",
        "--session",
        "s1",
        "--stale-after",
        "2",
        "--heartbeat",
        "1",
    ])
    .unwrap();
    let before = fake.mem.seen().len();
    let run_path = format!("/v1/runs/{run}");
    // Once the follow has read the run, the stage stops answering.
    let stop = async {
        let until = Instant::now() + Duration::from_secs(20);
        while !fake
            .mem
            .seen()
            .iter()
            .skip(before)
            .any(|s| s.method == "GET" && s.path == run_path)
        {
            assert!(Instant::now() < until, "the follow never read the run");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        fake.faults.v1_hang_from.store(
            fake.faults.v1_calls.load(Ordering::SeqCst) + 1,
            Ordering::SeqCst,
        );
    };
    let cfg = Config::default();
    let dir = h.downloads.clone();
    let follow = ham::cli::dispatch(inv, &api, &cfg, dir, 16 << 20, None);
    let (code, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(follow, stop)
    })
    .await
    .unwrap();
    assert_eq!(code, 1);
    for s in fake.mem.seen().into_iter().skip(before) {
        assert_eq!(s.method, "GET", "{} {}", s.method, s.path);
    }
}
