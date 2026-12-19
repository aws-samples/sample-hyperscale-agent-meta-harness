//! Review of issue 1350: the waiter `--until`, the dispatch of the command line, an `--ack` of a progress event id and `--oldest` with a
//! threshold, called in process on the stand-in stage (the real control-api handler), because the coverage build does not count a spawned
//! `ham`. A session of two runs: one run's head is stored, the other run's session has recorded nothing for a long time.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::backends::{Backends, BoxBuild};
use ham::https::HttpsPlane;
use ham::session_watch::{SessionWatchOptions, ack, oldest, until};
use ham::sigv4::Signer;
use ham_core::backends::BackendDef;
use ham_core::command::{FileInputs, WatchAck, parse, parse_with_file};
use ham_core::config::Config;
use ham_core::session_watch::Kind;
use harness_protocol::envelope::EventType;
use home::{Home, ham, json_lines, text};
use serde_json::{Value, json};
use std::process::Output;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{Fake, REGION, creds};

const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        text(&o.stdout),
        text(&o.stderr)
    )
}

/// A run started as a script starts it, with `--session`, returning at once.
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

fn newest(fake: &Fake, run: &str, t: EventType) -> String {
    let g = fake.mem.inner.lock().unwrap();
    g.events
        .iter()
        .filter(|e| e.run_id == run && e.event_type == t)
        .map(|e| e.event_id.clone())
        .max()
        .unwrap()
}

/// run-session's word that the head of the run's session 1 is stored.
fn stored(fake: &Fake, run: &str) -> String {
    fake.mem.harness(
        run,
        EventType::RunWaiting,
        json!({"kind": "artifact-ready", "session": 1, "headSha": HEAD, "source": "final",
            "object": format!("runs/{run}/agents/direct/turns/1/bundle")}),
    );
    newest(fake, run, EventType::RunWaiting)
}

/// One event of the run's session (the stand-in's clock is months behind, so it is old by the service's clock).
fn progressed(fake: &Fake, run: &str) -> String {
    fake.mem.agent(
        run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "message", "text": "building"}),
    );
    newest(fake, run, EventType::TurnProgress)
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

/// The JSON lines a call printed into `out`.
fn printed(out: &Arc<Mutex<Vec<u8>>>) -> Vec<Value> {
    String::from_utf8(out.lock().unwrap().clone())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn options(no_progress_after: Option<Duration>) -> SessionWatchOptions {
    SessionWatchOptions {
        session: "s1".into(),
        json: true,
        interval: Duration::from_millis(20),
        heartbeat: Duration::from_secs(60),
        stale_after: Duration::from_secs(60),
        settle: Duration::from_secs(20),
        max_cycles: Some(50),
        no_progress_after,
    }
}

/// The one `transition` line of a call.
fn the_transition(lines: &[Value]) -> Value {
    let ts: Vec<&Value> = lines.iter().filter_map(|l| l.get("transition")).collect();
    assert_eq!(ts.len(), 1, "{lines:?}");
    ts[0].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1350pfix_cov_until_ack_and_oldest_run_in_process() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "d1350pfix-cov");
    let quiet_run = start(&h, "Write file a", "s1").await;
    let ready_run = start(&h, "Write file b", "s1").await;
    let quiet = progressed(&fake, &quiet_run);
    let ready = stored(&fake, &ready_run);
    let a = api(&fake);
    // `until` with the named kind and no threshold: the stored head, exit 0.
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let code = tokio::time::timeout(
        Duration::from_secs(30),
        until(
            &a,
            &options(None),
            &[Kind::ArtifactReady],
            Sink(out.clone()),
        ),
    )
    .await
    .unwrap();
    let t = the_transition(&printed(&out));
    assert_eq!(
        (code, t["transitionId"].clone(), t["kind"].clone()),
        (0, json!(ready), json!("artifact_ready")),
        "{t}"
    );
    // `until complete` with a threshold: the quiet session is an unnamed blocker, exit 3.
    let one_minute = Some(Duration::from_secs(60));
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let code = tokio::time::timeout(
        Duration::from_secs(30),
        until(
            &a,
            &options(one_minute),
            &[Kind::Complete],
            Sink(out.clone()),
        ),
    )
    .await
    .unwrap();
    let t = the_transition(&printed(&out));
    assert_eq!(
        (code, t["transitionId"].clone(), t["kind"].clone()),
        (3, json!(quiet), json!("no_progress")),
        "{t}"
    );
    // `--oldest` with a threshold: the oldest outstanding transition is the quiet session's (its id is the older event).
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let code = tokio::time::timeout(
        Duration::from_secs(30),
        oldest(&a, &options(one_minute), Sink(out.clone())),
    )
    .await
    .unwrap();
    let t = the_transition(&printed(&out));
    assert_eq!((code, t["transitionId"].clone()), (0, json!(quiet)), "{t}");
    // `--ack` of the progress event id, in process: the stage records it.
    let path = format!("/v1/runs/{quiet_run}/watch/ack");
    let before = fake.mem.posts(&path).len();
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let code = ack(
        &a,
        "s1",
        &WatchAck {
            run_id: quiet_run.clone(),
            transition_id: quiet.clone(),
        },
        true,
        Sink(out.clone()),
    )
    .await;
    assert_eq!(code, 0, "{:?}", printed(&out));
    assert_eq!(fake.mem.posts(&path).len(), before + 1);
}

/// `ham watch --session s1 --until complete` through the dispatch of the command line in process, with the file's threshold handed to the
/// parse as the binary hands it: the quiet session is a blocker that was not named, so the dispatch returns 3.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1350pfix_cov_until_is_dispatched_with_the_threshold_of_the_file() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "d1350pfix-cov-dispatch");
    let run = start(&h, "Write file a", "s1").await;
    let _quiet = progressed(&fake, &run);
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
    let a = Api::new(Arc::new(
        Backends::connect(defs, None, factory).await.unwrap(),
    ));
    let words = ["watch", "--session", "s1", "--until", "complete", "--json"];
    let file = FileInputs {
        preview: Vec::new(),
        no_progress_after_s: Some(60),
    };
    // The file's one minute is the threshold the parse alone does not have.
    assert_ne!(
        parse(&words).unwrap(),
        parse_with_file(&words, &file).unwrap()
    );
    let inv = parse_with_file(&words, &file).unwrap();
    let cfg = Config::default();
    let dispatched = ham::cli::dispatch(inv, &a, &cfg, h.downloads.clone(), 16 << 20, None);
    let code = tokio::time::timeout(Duration::from_secs(30), dispatched)
        .await
        .unwrap();
    assert_eq!(code, 3);
}
