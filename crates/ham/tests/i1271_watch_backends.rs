//! Issue 1271, point 2: `ham watch` without a run id and `ham watch --session <name>` over several backends with no `--backend`. Two
//! stand-in stages (the real control-api handler, `tests/support`), each holding runs of session `s1` with their own transitions, are the
//! backends `work` and `spare` of one config; a third backend `lab` at a closed port is a backend that never answers. `ham watch` follows
//! the newest run of every backend and names its backend; `--once`, a follow and `--oldest` read each backend on its own and name the
//! backend in every line about a run; `--ack` reaches the backend that holds the run; a backend that fails is named while the others'
//! lines go on, and a follow that had no complete read of one backend for `--stale-after` says so and exits 1. With one backend, and
//! with `--backend <alias>`, the lines are those of a watch of one stage. Nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::backends::{Backends, BoxBuild, BuildFailure};
use ham::https::HttpsPlane;
use ham::session_watch::{SessionWatchOptions, follow};
use ham::sigv4::Signer;
use ham_core::backends::BackendDef;
use harness_protocol::envelope::{EventType, Payload};
use home::{Home, ham, json_lines, text};
use serde_json::{Value, json};
use std::process::Output;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{Fake, REGION, creds, zip_bytes};

const REASON: &str = "total_time: the run used the 24 hours it was given";

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        text(&o.stdout),
        text(&o.stderr)
    )
}

/// An address that refuses every connection for as long as the test process lives (as `b584_cli_backends.rs` holds one).
async fn closed_port() -> String {
    let held = tokio::net::TcpSocket::new_v4().unwrap();
    held.bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap();
    let port = held.local_addr().unwrap().port();
    std::mem::forget(held);
    format!("http://127.0.0.1:{port}/direct")
}

/// A home whose config names `backends` (alias, endpoint) as `[[backend]]` tables and no top-level stage; one pair is a config of one
/// backend in the top-level keys, as a user with one stage writes it.
fn home_of(label: &str, backends: &[(&str, &str)]) -> Home {
    let h = home::home_with(backends[0].1, label, "ham-test");
    if backends.len() > 1 {
        let mut config = "configVersion = 1\n".to_string();
        for (alias, endpoint) in backends {
            config.push_str(&format!(
                "\n[[backend]]\nalias = \"{alias}\"\napiEndpoint = \"{endpoint}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n"
            ));
        }
        std::fs::write(h.config.join("ham/config.toml"), config).unwrap();
    }
    h
}

fn single(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 2,
        base: Duration::from_millis(5),
    })
}

/// The client of several backends, in process: one plane for each (alias, endpoint), as `ham` builds them from the config.
async fn several(backends: &[(&str, &str)]) -> Api<Backends<HttpsPlane>> {
    let defs: Vec<BackendDef> = backends
        .iter()
        .map(|(alias, endpoint)| BackendDef {
            alias: (*alias).to_string(),
            api_endpoint: Some((*endpoint).to_string()),
            region: Some(REGION.to_string()),
            aws_profile: None,
            customer_content: false,
        })
        .collect();
    let factory = |d: BackendDef| -> BoxBuild<HttpsPlane> {
        Box::pin(async move {
            HttpsPlane::new(
                d.api_endpoint.as_deref().unwrap_or_default(),
                Signer::new(REGION, creds()),
            )
            .map_err(|e| BuildFailure {
                text: e.to_string(),
                credentials: false,
            })
        })
    };
    let b = Backends::connect(defs, None, factory).await.unwrap();
    Api::new(Arc::new(b)).with_retry(Retry {
        attempts: 2,
        base: Duration::from_millis(5),
    })
}

/// A run of session `s1` started on `fake`'s stage.
async fn start(fake: &Fake, prompt: &str) -> String {
    let req = serde_json::from_value::<harness_protocol::api::v1::StartDirectRunRequest>(
        json!({"prompt": prompt, "target": {"mode": "s3-only"}, "model": support::MODEL, "watchSession": "s1"}),
    )
    .unwrap();
    let key: String = prompt.chars().filter(char::is_ascii_alphanumeric).collect();
    single(fake)
        .start_direct_run(&req, &format!("k-{key}"))
        .await
        .unwrap()
        .run_id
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

/// The run stopped paused at its total time and delivered its work. Returns its transition id.
fn pause(fake: &Fake, run: &str) -> String {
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
    status_event(fake, run, "paused")
}

/// The run completed with its zip. Returns its transition id.
fn complete(fake: &Fake, run: &str) -> String {
    fake.mem.complete_run(run, true).unwrap();
    fake.mem.finish_run(run);
    status_event(fake, run, "complete")
}

fn kind<'a>(lines: &'a [Value], k: &str) -> Vec<&'a Value> {
    lines.iter().filter(|l| l.get(k).is_some()).collect()
}

/// A writer a follow prints into.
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

fn opts(heartbeat_ms: u64, stale_ms: u64, cycles: u32) -> SessionWatchOptions {
    SessionWatchOptions {
        session: "s1".into(),
        json: true,
        interval: Duration::from_millis(20),
        heartbeat: Duration::from_millis(heartbeat_ms),
        stale_after: Duration::from_millis(stale_ms),
        settle: Duration::from_millis(10),
        max_cycles: Some(cycles),
        no_progress_after: None,
    }
}

fn json_of(out: &Arc<Mutex<Vec<u8>>>) -> Vec<Value> {
    String::from_utf8(out.lock().unwrap().clone())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Two stages with runs of `s1`: on `work` run a1 paused and run a2 active; on `spare`, started after them, run b1 complete. The
/// transitions come in that order: a1's, then b1's. Returns (work, spare, [a1, a2, b1], [a1's transition, b1's transition]).
async fn two_stages() -> (Arc<Fake>, Arc<Fake>, Vec<String>, Vec<String>) {
    let work = Fake::start().await;
    let spare = Fake::start().await;
    let a1 = start(&work, "Write file a1").await;
    let a2 = start(&work, "Write file a2").await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let b1 = start(&spare, "Write file b1").await;
    let ta = pause(&work, &a1);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let tb = complete(&spare, &b1);
    (work, spare, vec![a1, a2, b1], vec![ta, tb])
}

/// The (run, backend) of each line of `kind`, the body under `kind`.
fn by_backend(lines: &[Value], k: &str) -> Vec<(String, Value)> {
    kind(lines, k)
        .iter()
        .map(|l| {
            (
                l[k]["runId"].as_str().unwrap_or_default().to_string(),
                l[k]["backend"].clone(),
            )
        })
        .collect()
}

fn acks_posted(fake: &Fake) -> usize {
    fake.mem
        .seen()
        .iter()
        .filter(|s| s.method == "POST" && s.path.ends_with("/watch/ack"))
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_watch_without_a_run_id_follows_the_newest_run_of_every_backend_and_names_it() {
    let (work, spare, runs, _) = two_stages().await;
    let lab = closed_port().await;
    let h = home_of(
        "i1271-newest",
        &[
            ("work", &work.endpoint),
            ("spare", &spare.endpoint),
            ("lab", &lab),
        ],
    );
    let o = ham(&h, &["watch", "--once", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "run b1 is complete: {}", said(&o));
    let lines = json_lines(&o);
    assert_eq!(lines.len(), 1, "{}", said(&o));
    assert_eq!(lines[0]["run"]["runId"], json!(runs[2]), "{}", said(&o));
    let err = text(&o.stderr);
    assert!(
        err.contains(&format!(
            "ham: watching {}, the newest run, on backend spare",
            runs[2]
        )),
        "{err}"
    );
    assert!(
        err.contains("lab: not reachable") && err.contains("a newer run may be there"),
        "{err}"
    );
    // No backend answers: the command fails and says so.
    let other = closed_port().await;
    let h = home_of("i1271-newest-none", &[("lab", &lab), ("other", &other)]);
    let o = ham(&h, &["watch", "--once"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert!(
        text(&o.stderr).contains("no backend answered"),
        "{}",
        said(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_watch_once_reads_every_backend_and_names_the_backend_of_each_line() {
    let (work, spare, runs, ts) = two_stages().await;
    let h = home_of(
        "i1271-once",
        &[("work", &work.endpoint), ("spare", &spare.endpoint)],
    );
    let o = ham(&h, &["watch", "--session", "s1", "--once", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let lines = json_lines(&o);
    let mut registered = by_backend(&lines, "registered");
    registered.sort_by(|a, b| a.0.cmp(&b.0));
    let mut want = vec![
        (runs[0].clone(), json!("work")),
        (runs[1].clone(), json!("work")),
        (runs[2].clone(), json!("spare")),
    ];
    want.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(registered, want, "{lines:?}");
    let t = kind(&lines, "transition");
    assert_eq!(t.len(), 2, "each transition once: {lines:?}");
    assert_eq!(
        t[0]["transition"]["transitionId"],
        json!(ts[0]),
        "{lines:?}"
    );
    assert_eq!(t[0]["transition"]["backend"], json!("work"), "{lines:?}");
    assert_eq!(
        t[1]["transition"]["transitionId"],
        json!(ts[1]),
        "{lines:?}"
    );
    assert_eq!(t[1]["transition"]["backend"], json!("spare"), "{lines:?}");
    let summary = &kind(&lines, "summary")[0]["summary"];
    assert_eq!(summary["runs"], json!(3), "{summary}");
    assert_eq!(summary["failed"], json!([]), "{summary}");
    // The plain lines put the backend where the run id is.
    let o = ham(&h, &["watch", "--session", "s1", "--once"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let out = text(&o.stdout);
    assert!(
        out.contains(&format!(
            "session s1: run {} on work is in the session (paused)",
            runs[0]
        )),
        "{out}"
    );
    assert!(
        out.contains(&format!(
            "session s1: run {} on spare complete (transition {})",
            runs[2], ts[1]
        )),
        "{out}"
    );
    assert_eq!(
        out.lines().last().unwrap(),
        "session s1: 3 runs, 1 open, 2 outstanding transitions (work: 2 runs, 1 open, 1 outstanding transition; spare: 1 run, 0 open, 1 outstanding transition)",
        "{out}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_watch_once_with_a_backend_that_fails_prints_the_others_and_exits_1_naming_it() {
    let (work, spare, _, ts) = two_stages().await;
    let lab = closed_port().await;
    let h = home_of(
        "i1271-once-lab",
        &[
            ("work", &work.endpoint),
            ("spare", &spare.endpoint),
            ("lab", &lab),
        ],
    );
    let o = ham(&h, &["watch", "--session", "s1", "--once", "--json"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let lines = json_lines(&o);
    let t = kind(&lines, "transition");
    assert_eq!(t.len(), 2, "{lines:?}");
    assert_eq!(t[0]["transition"]["transitionId"], json!(ts[0]));
    assert_eq!(t[1]["transition"]["backend"], json!("spare"));
    let failed = &kind(&lines, "summary")[0]["summary"]["failed"];
    assert_eq!(failed.as_array().unwrap().len(), 1, "{failed}");
    assert_eq!(failed[0]["backend"], json!("lab"), "{failed}");
    let o = ham(&h, &["watch", "--session", "s1", "--once"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let last = text(&o.stdout).lines().last().unwrap().to_string();
    assert!(
        last.contains("; lab: ") && last.ends_with("nothing here says the runs of lab are fine"),
        "{last}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_watch_a_follow_over_two_backends_prints_each_transition_once_with_its_backend() {
    let (work, spare, runs, ts) = two_stages().await;
    let api = several(&[("work", &work.endpoint), ("spare", &spare.endpoint)]).await;
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let code = follow(&api, &opts(30, 30_000, 6), Sink(out.clone())).await;
    assert_eq!(code, 1, "a follow stopped at its cycle bound");
    let lines = json_of(&out);
    let mut registered = by_backend(&lines, "registered");
    registered.sort_by(|a, b| a.0.cmp(&b.0));
    let mut want = vec![
        (runs[0].clone(), json!("work")),
        (runs[1].clone(), json!("work")),
        (runs[2].clone(), json!("spare")),
    ];
    want.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(registered, want, "each run once: {lines:?}");
    let t: Vec<(Value, Value)> = kind(&lines, "transition")
        .iter()
        .map(|l| {
            (
                l["transition"]["transitionId"].clone(),
                l["transition"]["backend"].clone(),
            )
        })
        .collect();
    // Each backend is read at its own pace, so the lines of two backends come in the order their reads end.
    let mut t = t;
    t.sort_by_key(|(id, _)| id.as_str().unwrap_or_default().to_string());
    assert_eq!(
        t,
        vec![
            (json!(ts[0]), json!("work")),
            (json!(ts[1]), json!("spare"))
        ],
        "each transition once, with its backend: {lines:?}"
    );
    let beats = kind(&lines, "heartbeat");
    assert!(beats.len() >= 2, "{lines:?}");
    let last = &beats.last().unwrap()["heartbeat"];
    assert_eq!(last["runs"], json!(3), "{last}");
    assert_eq!(last["failed"], json!([]), "{last}");
    let names: Vec<&Value> = last["backends"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| &b["backend"])
        .collect();
    assert_eq!(names, vec![&json!("work"), &json!("spare")], "{last}");
    assert!(kind(&lines, "stale").is_empty(), "{lines:?}");
    // A transition that comes later on one backend is printed once, with its backend, and nothing is printed twice.
    let api = several(&[("work", &work.endpoint), ("spare", &spare.endpoint)]).await;
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let printer = {
        let out = out.clone();
        tokio::spawn(async move { follow(&api, &opts(30, 30_000, 40), Sink(out)).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    let ta2 = complete(&work, &runs[1]);
    assert_eq!(printer.await.unwrap(), 1);
    let lines = json_of(&out);
    let t: Vec<(Value, Value)> = kind(&lines, "transition")
        .iter()
        .map(|l| {
            (
                l["transition"]["transitionId"].clone(),
                l["transition"]["backend"].clone(),
            )
        })
        .collect();
    // The first two come from the first read of each backend, in the order those reads end; the later one comes after both.
    let mut t = t;
    let first = 2.min(t.len());
    t[..first].sort_by_key(|(id, _)| id.as_str().unwrap_or_default().to_string());
    assert_eq!(
        t,
        vec![
            (json!(ts[0]), json!("work")),
            (json!(ts[1]), json!("spare")),
            (json!(ta2), json!("work"))
        ],
        "{lines:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_watch_a_backend_that_fails_is_named_in_the_heartbeat_and_the_follow_goes_stale_on_it()
 {
    let (work, _spare, _, ts) = two_stages().await;
    let lab = closed_port().await;
    let api = several(&[("work", &work.endpoint), ("lab", &lab)]).await;
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let started = std::time::Instant::now();
    let code = follow(&api, &opts(40, 600, 500), Sink(out.clone())).await;
    assert_eq!(code, 1, "stale ends a follow with 1");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    let lines = json_of(&out);
    // The other backend's lines go on.
    let t = kind(&lines, "transition");
    assert_eq!(t.len(), 1, "{lines:?}");
    assert_eq!(t[0]["transition"]["transitionId"], json!(ts[0]));
    assert_eq!(t[0]["transition"]["backend"], json!("work"));
    // The heartbeat names the backend that failed and why.
    let beats = kind(&lines, "heartbeat");
    assert!(!beats.is_empty(), "{lines:?}");
    // A heartbeat that comes while lab's first read is still in flight shows it with no complete read; every later one names it as failed.
    for b in &beats {
        let lab = &b["heartbeat"]["backends"][1];
        assert_eq!(
            (lab["backend"].clone(), lab["lastCompleteRead"].clone()),
            (json!("lab"), json!(null)),
            "{b}"
        );
    }
    let failing: Vec<&&Value> = beats
        .iter()
        .skip_while(|b| b["heartbeat"]["failed"] == json!([]))
        .collect();
    assert!(!failing.is_empty(), "a heartbeat names lab: {lines:?}");
    for b in failing {
        let failed = &b["heartbeat"]["failed"];
        assert_eq!(failed[0]["backend"], json!("lab"), "{b}");
        assert!(
            failed[0]["error"]
                .as_str()
                .unwrap()
                .contains("could not be read"),
            "{b}"
        );
        assert_eq!(b["heartbeat"]["runs"], json!(2), "work's runs: {b}");
    }
    // Stale, once, as the last line, naming the backend that had no complete read and no other.
    let stale = kind(&lines, "stale");
    assert_eq!(stale.len(), 1, "{lines:?}");
    assert_eq!(lines.last().unwrap(), stale[0]);
    let backends = stale[0]["stale"]["backends"].as_array().unwrap();
    assert_eq!(backends.len(), 1, "{lines:?}");
    assert_eq!(backends[0]["backend"], json!("lab"));
    assert_eq!(backends[0]["lastCompleteRead"], json!(null));
    // The plain lines say the same in words.
    let api = several(&[("work", &work.endpoint), ("lab", &lab)]).await;
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let mut o = opts(40, 400, 500);
    o.json = false;
    assert_eq!(follow(&api, &o, Sink(out.clone())).await, 1);
    let plain = String::from_utf8(out.lock().unwrap().clone()).unwrap();
    assert!(
        plain.contains("session s1: heartbeat: work: last complete read "),
        "{plain}"
    );
    assert!(
        plain.contains("; lab: the list of runs could not be read: "),
        "{plain}"
    );
    let last = plain.lines().last().unwrap();
    assert!(
        last.starts_with(
            "session s1: the watch is stale: lab: no read completed since the watch started ("
        ) && last.ends_with("; nothing here says the runs are fine")
            && !last.contains(" work:"),
        "{last}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_watch_oldest_takes_the_oldest_transition_of_every_backend_then_acks_reach_its_backend()
 {
    let work = Fake::start().await;
    let spare = Fake::start().await;
    // The older transition is on the second backend in config order, so a pick of the first backend's oldest would be wrong.
    let b1 = start(&spare, "Write file b1").await;
    let a1 = start(&work, "Write file a1").await;
    let tb = pause(&spare, &b1);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let ta = complete(&work, &a1);
    assert!(tb < ta, "the transition of spare is the older");
    let h = home_of(
        "i1271-oldest",
        &[("work", &work.endpoint), ("spare", &spare.endpoint)],
    );
    let call = || ham(&h, &["watch", "--session", "s1", "--oldest", "--json"]);
    let o = call().await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let lines = json_lines(&o);
    assert_eq!(lines.len(), 1, "one line: {}", said(&o));
    assert_eq!(
        lines[0]["transition"]["transitionId"],
        json!(tb),
        "{}",
        said(&o)
    );
    assert_eq!(
        lines[0]["transition"]["backend"],
        json!("spare"),
        "{}",
        said(&o)
    );
    // A call before the --ack prints the same one again.
    let again = json_lines(&call().await);
    assert_eq!(again[0]["transition"]["transitionId"], json!(tb));
    // --ack needs no --backend: the POST goes to the backend that holds the run, and to no other.
    let (before_work, before_spare) = (acks_posted(&work), acks_posted(&spare));
    let o = ham(
        &h,
        &[
            "watch",
            "--session",
            "s1",
            "--ack",
            &format!("{b1}:{tb}"),
            "--json",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let line = &json_lines(&o)[0];
    assert_eq!(line["ack"]["recorded"], json!(true), "{line}");
    assert_eq!(line["ack"]["backend"], json!("spare"), "{line}");
    assert_eq!(acks_posted(&spare), before_spare + 1);
    assert_eq!(
        acks_posted(&work),
        before_work,
        "no POST to the other backend"
    );
    let o = ham(
        &h,
        &["watch", "--session", "s1", "--ack", &format!("{b1}:{tb}")],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert_eq!(
        text(&o.stdout).trim_end(),
        format!("session s1: run {b1} on spare transition {tb} was already acknowledged")
    );
    // After the --ack the next call prints the next oldest, on the other backend.
    let next = json_lines(&call().await);
    assert_eq!(next[0]["transition"]["transitionId"], json!(ta));
    assert_eq!(next[0]["transition"]["backend"], json!("work"));
    // An id that is no transition of the run is refused before any POST.
    let o = ham(
        &h,
        &["watch", "--session", "s1", "--ack", &format!("{a1}:{tb}")],
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert_eq!(acks_posted(&work), before_work);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_watch_oldest_waits_for_a_backend_not_read_yet_and_never_prints_a_newer_one() {
    let work = Fake::start().await;
    let a1 = start(&work, "Write file a1").await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let ta = complete(&work, &a1);
    let _ = ta;
    let lab = closed_port().await;
    let api = several(&[("work", &work.endpoint), ("lab", &lab)]).await;
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let code = ham::session_watch::oldest(&api, &opts(40, 400, 500), Sink(out.clone())).await;
    assert_eq!(code, 1, "stale on lab: the pick waits for every backend");
    let lines = json_of(&out);
    assert!(
        kind(&lines, "transition").is_empty(),
        "no pick before every backend was read: {lines:?}"
    );
    let stale = kind(&lines, "stale");
    assert_eq!(stale.len(), 1, "{lines:?}");
    assert_eq!(stale[0]["stale"]["backends"][0]["backend"], json!("lab"));
}

// ---- guards: green on the base too ------------------------------------------------------------------------------------------------

/// One backend, and `--backend <alias>` beside a second backend, print the lines of a watch of one stage: `--once` plain and JSON byte for
/// byte the same, no `backend` member and no ` on <alias>`; `--oldest` the same line; `ham watch` and `ham watch <runId>` name no backend.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_watch_one_backend_and_a_named_backend_print_what_a_watch_of_one_stage_prints() {
    let (work, spare, runs, ts) = two_stages().await;
    let one = home_of("i1271-guard-one", &[("default", &work.endpoint)]);
    let two = home_of(
        "i1271-guard-two",
        &[("work", &work.endpoint), ("spare", &spare.endpoint)],
    );
    for json in [false, true] {
        let mut args = vec!["watch", "--session", "s1", "--once"];
        if json {
            args.push("--json");
        }
        let a = ham(&one, &args).await;
        let mut named = vec!["--backend", "work"];
        named.extend_from_slice(&args);
        let b = ham(&two, &named).await;
        assert_eq!(a.status.code(), Some(0), "{}", said(&a));
        assert_eq!(b.status.code(), Some(0), "{}", said(&b));
        assert_eq!(text(&a.stdout), text(&b.stdout), "json {json}");
        let out = text(&a.stdout);
        assert!(
            !out.contains("backend") && !out.contains(" on work"),
            "{out}"
        );
        if !json {
            assert_eq!(
                out.lines().last().unwrap(),
                "session s1: 2 runs, 1 open, 1 outstanding transition",
                "{out}"
            );
            assert!(
                out.contains(&format!(
                    "session s1: run {} paused (transition {}): {REASON}",
                    runs[0], ts[0]
                )),
                "{out}"
            );
        }
    }
    let a = ham(&one, &["watch", "--session", "s1", "--oldest", "--json"]).await;
    let b = ham(
        &two,
        &[
            "--backend",
            "work",
            "watch",
            "--session",
            "s1",
            "--oldest",
            "--json",
        ],
    )
    .await;
    assert_eq!(a.status.code(), Some(0), "{}", said(&a));
    assert_eq!(text(&a.stdout), text(&b.stdout));
    assert_eq!(
        json_lines(&a)[0]["transition"]["transitionId"],
        json!(ts[0])
    );
    assert!(json_lines(&a)[0]["transition"].get("backend").is_none());
    // `ham watch` with one backend, and `ham watch <runId>` with two, say nothing of a backend.
    let o = ham(&one, &["watch", "--once", "--json"]).await;
    assert_eq!(
        json_lines(&o)[0]["run"]["runId"],
        json!(runs[1]),
        "{}",
        said(&o)
    );
    assert!(!text(&o.stderr).contains("watching"), "{}", said(&o));
    let o = ham(&two, &["watch", &runs[0], "--once", "--json"]).await;
    assert_eq!(o.status.code(), Some(11), "a paused run: {}", said(&o));
    assert_eq!(json_lines(&o)[0]["run"]["runId"], json!(runs[0]));
    assert!(!text(&o.stderr).contains("watching"), "{}", said(&o));
}

/// A follow of one backend, and of a named one beside a second, prints the lines it printed before: the same `registered` and `transition`
/// lines, and a heartbeat with no `backends` or `failed` member.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_watch_a_follow_of_one_backend_or_a_named_one_keeps_its_lines() {
    let (work, spare, _, _) = two_stages().await;
    let run = |api_lines: Vec<Value>| -> (Vec<Value>, Vec<Value>) {
        let not_beat: Vec<Value> = api_lines
            .iter()
            .filter(|l| l.get("heartbeat").is_none())
            .cloned()
            .collect();
        let beats: Vec<Value> = api_lines
            .iter()
            .filter(|l| l.get("heartbeat").is_some())
            .cloned()
            .collect();
        (not_beat, beats)
    };
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    assert_eq!(
        follow(&single(&work), &opts(30, 30_000, 5), Sink(out.clone())).await,
        1
    );
    let (a, beats_a) = run(json_of(&out));
    let api = several(&[("work", &work.endpoint), ("spare", &spare.endpoint)]).await;
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    assert_eq!(
        follow(&api.on("work"), &opts(30, 30_000, 5), Sink(out.clone())).await,
        1
    );
    let (b, beats_b) = run(json_of(&out));
    assert_eq!(a, b);
    assert!(!a.is_empty());
    for beat in beats_a.iter().chain(&beats_b) {
        // The set of keys, not their order: serde_json keeps insertion order when another crate of the same build turns on
        // `preserve_order` (control-api and worker-api do), and sorts them otherwise.
        let mut keys: Vec<&String> = beat["heartbeat"].as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            vec!["lastCompleteRead", "open", "outstanding", "runs", "silent"],
            "{beat}"
        );
    }
    assert!(!beats_a.is_empty() && !beats_b.is_empty());
}

/// An address that accepts every connection and never answers, for as long as the test process lives: a backend whose reads hang.
async fn hanging_port() -> String {
    let listener = crate::support::reachable::reachable_tokio_listener();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        loop {
            let (sock, _) = crate::support::accept::accept_retrying(|| listener.accept()).await;
            held.push(sock);
        }
    });
    format!("http://127.0.0.1:{port}/direct")
}

/// The first heartbeat of a watch over several backends waits for the first read of every backend (or one `--heartbeat` after the start),
/// so a backend that answers first gives no heartbeat that a reader of `--oldest` would take for its one line. Here `lab` never answers:
/// with a heartbeat of 10 s and a stale limit of 0.6 s, the follow and `--oldest` print no heartbeat at all and end stale on `lab`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_watch_the_first_heartbeat_waits_for_the_first_read_of_every_backend() {
    let (work, _spare, _, ts) = two_stages().await;
    let lab = hanging_port().await;
    for oldest in [false, true] {
        let api = several(&[("work", &work.endpoint), ("lab", &lab)]).await;
        let out = Arc::new(Mutex::new(Vec::<u8>::new()));
        let o = opts(10_000, 600, 500);
        let code = if oldest {
            ham::session_watch::oldest(&api, &o, Sink(out.clone())).await
        } else {
            follow(&api, &o, Sink(out.clone())).await
        };
        assert_eq!(code, 1, "oldest {oldest}");
        let lines = json_of(&out);
        assert!(
            kind(&lines, "heartbeat").is_empty(),
            "no heartbeat before lab's first read ended: {lines:?}"
        );
        let stale = kind(&lines, "stale");
        assert_eq!(stale.len(), 1, "{lines:?}");
        assert_eq!(stale[0]["stale"]["backends"][0]["backend"], json!("lab"));
        if !oldest {
            // work's lines did not wait for lab.
            let t = kind(&lines, "transition");
            assert_eq!(t.len(), 1, "{lines:?}");
            assert_eq!(t[0]["transition"]["transitionId"], json!(ts[0]));
        } else {
            assert!(kind(&lines, "transition").is_empty(), "{lines:?}");
        }
    }
}
