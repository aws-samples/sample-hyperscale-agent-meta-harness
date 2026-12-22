//! Issue 1470, the review of the read for the goal-loop card in a line-mode follow (`ham watch` without `--once`): the one read of the run
//! that the card of a brake asks for counts as made only when it answers, so a read that fails is made again at the next cycle; and a failed
//! read counts in the waits of the reason reads only when it was the read of the reason that was due. Each test has its own stand-in control plane, whose first answers to the read of the run fail.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, Retry};
use ham::http::{ControlPlane, Response, TransportError};
use ham::watch::WatchOptions;
use harness_protocol::envelope::Envelope;
use harness_protocol::store::event_shard;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RUN: &str = "01MC5V0P7G2AM9F6H1J8K3WXYZ";
const TEXT: &str = "The harness ended the run: 5 rounds in a row changed no file.";

fn event(n: u32, ty: &str, agent: bool, value: Value) -> Value {
    let mut v = json!({
        "schemaVersion": 1, "eventId": format!("01MC5V0P7G2AM9F6H1J8{n:06}"), "runId": RUN, "seq": n, "ts": "2026-12-20T10:00:00Z",
        "type": ty, "authority": if agent { "agent" } else { "harness" }, "payload": {"kind": "inline", "value": value}
    });
    if agent {
        v["agentId"] = json!("direct");
    }
    v
}

/// The run's start and a resumable brake while the run is still active.
fn braked() -> Vec<Value> {
    vec![
        event(
            1,
            "session.started",
            false,
            json!({"agentId": "direct", "engine": "cline", "modelId": "m"}),
        ),
        event(
            2,
            "goal.status",
            false,
            json!({"status": "active", "phase": "green"}),
        ),
        event(
            3,
            "turn.progress",
            true,
            json!({"turn": 1, "kind": "goal-loop", "phase": "brake", "rule": "no-progress", "text": TEXT, "filesChanged": 2}),
        ),
    ]
}

/// The run's detail, with one uploaded file in its summary.
fn detail() -> Value {
    json!({"summary": {"runId": RUN, "status": "active", "phase": "green", "target": {"mode": "s3-only"}, "uploads": 1,
        "createdAt": "2026-12-20T09:59:00Z", "ownerPrincipalArn": "arn:aws:sts::111111111111:assumed-role/Dev/me"},
        "objective": "Write one file", "tokensUsed": 0, "costUsd": 0.0})
}

/// A stand-in control plane: the events of `events` (the later ones from the `later`th read of the harness shard on), and the run's detail,
/// whose first read (the follow's read before its loop) answers and whose next `fail_first` reads answer 503; with `fail_active` every read while the later events are not shown answers 503 too, and so do
/// the first `fail_after_end` reads after they are. Each read of the run is logged with the time it was made.
struct Plane {
    events: Vec<Value>,
    early: usize,
    later: usize,
    fail_first: usize,
    fail_active: bool,
    fail_after_end: usize,
    shard0_reads: AtomicUsize,
    /// Each read of the run: when it was made, whether it failed and whether the run's end was shown when it was made.
    run_reads: Mutex<Vec<(Instant, bool, bool)>>,
    reads_after_end: AtomicUsize,
}

impl Plane {
    fn new(events: Vec<Value>, early: usize, later: usize, fail_first: usize) -> Arc<Self> {
        Arc::new(Self {
            events,
            early,
            later,
            fail_first,
            fail_active: false,
            fail_after_end: 0,
            shard0_reads: AtomicUsize::new(0),
            run_reads: Mutex::new(Vec::new()),
            reads_after_end: AtomicUsize::new(0),
        })
    }

    fn reply(status: u16, body: &Value) -> Result<Response, TransportError> {
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body: serde_json::to_vec(body).unwrap(),
        })
    }

    fn run_reads(&self) -> Vec<(Instant, bool, bool)> {
        self.run_reads.lock().unwrap().clone()
    }
}

impl ControlPlane for Plane {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let (route, query) = path.split_once('?').unwrap_or((path, ""));
        if method == "GET" && route == format!("/v1/runs/{RUN}") {
            let mut reads = self.run_reads.lock().unwrap();
            let n = reads.len() + 1;
            let ended = self.shard0_reads.load(Ordering::SeqCst) >= self.later;
            let failed = n > 1
                && (n <= self.fail_first + 1
                    || (self.fail_active && !ended)
                    || (ended
                        && self.reads_after_end.fetch_add(1, Ordering::SeqCst)
                            < self.fail_after_end));
            reads.push((Instant::now(), failed, ended));
            drop(reads);
            if failed {
                return Self::reply(
                    503,
                    &json!({"code": "unavailable", "message": "the store is busy"}),
                );
            }
            return Self::reply(200, &detail());
        }
        if method == "GET" && route == format!("/v1/runs/{RUN}/events") {
            let q: BTreeMap<&str, &str> = query
                .split('&')
                .filter_map(|kv| kv.split_once('='))
                .collect();
            let shard: u8 = q["shard"].parse().unwrap();
            let after = q.get("after").copied();
            let shown = if shard == 0 {
                let n = self.shard0_reads.fetch_add(1, Ordering::SeqCst) + 1;
                if n >= self.later {
                    self.events.len()
                } else {
                    self.early
                }
            } else if self.shard0_reads.load(Ordering::SeqCst) >= self.later {
                self.events.len()
            } else {
                self.early
            };
            let mut mine: Vec<Value> = self.events[..shown]
                .iter()
                .filter(|e| {
                    let env: Envelope = serde_json::from_value((*e).clone()).unwrap();
                    event_shard(env.authority, env.agent_id.as_deref()) == shard
                })
                .filter(|e| after.is_none_or(|a| e["eventId"].as_str().unwrap() > a))
                .cloned()
                .collect();
            mine.sort_by(|a, b| a["eventId"].as_str().cmp(&b["eventId"].as_str()));
            return Self::reply(200, &json!({"events": mine}));
        }
        Self::reply(404, &json!({"code": "not-found", "message": path}))
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        unreachable!("these watches download nothing")
    }
}

fn api(plane: &Arc<Plane>) -> Api<Plane> {
    Api::new(plane.clone()).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    })
}

/// A line-mode follow of `plane` until `settle` after the run ended, with a base interval of `interval`.
async fn follow(plane: &Arc<Plane>, interval: Duration, settle: Duration) -> (String, String) {
    let opts = WatchOptions {
        interval,
        json: false,
        download_dir: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    ham::watch::watch_settled(&api(plane), RUN, &opts, settle, &mut out, &mut err)
        .await
        .unwrap();
    (
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

/// The read for the card that fails is made again at the next cycle: after the follow's first read (which answers) the read for the card
/// fails once, the next cycle reads the run again and that read answers, and the follow reads the run once more after its loop. The run ends
/// cleared, so no read of its reason is ever due: the reads between the first and the last are the reads for the card. Without the retry the
/// follow makes three reads (the first, the failed one and the one after the loop).
#[tokio::test]
async fn i1470fix_a_failed_read_for_the_card_is_made_again_at_the_next_cycle() {
    let mut events = braked();
    events.push(event(
        4,
        "goal.status",
        false,
        json!({"status": "cleared", "phase": "delivering"}),
    ));
    // The brake is shown from the first read on; the run ends cleared on the 6th read of the harness shard.
    let plane = Plane::new(events, 3, 6, 1);
    let (out, err) = follow(
        &plane,
        Duration::from_millis(20),
        Duration::from_millis(300),
    )
    .await;
    let failed: Vec<bool> = plane.run_reads().iter().map(|(_, f, _)| *f).collect();
    assert_eq!(
        failed,
        [false, true, false, false],
        "the follow's read, the failed read for the card, its read again at the next cycle and the read after the loop\n{out}\n{err}"
    );
    assert!(err.contains("ham: reading the run: "), "{err}");
    assert_eq!(
        out.matches("Goal loop stopped by the harness:").count(),
        1,
        "{out}"
    );
}

/// The failed reads for the card, made before the run's reason is due, do not grow the waits of the reason reads: when the run then stalls in
/// its delivery and the reason read fails once, the read after it waits the base interval doubled once (one failed reason read), not more.
#[tokio::test]
async fn i1470fix_a_failed_read_for_the_card_is_no_failure_of_the_reason_read() {
    let mut events = braked();
    let early = events.len();
    events.push(event(
        4,
        "goal.status",
        false,
        json!({"status": "stalled", "phase": "delivering"}),
    ));
    events.push(event(
        5,
        "run.completed",
        false,
        json!({"status": "stalled", "detail": TEXT}),
    ));
    let interval = Duration::from_millis(250);
    // Every read of the run fails while the run is active (the end is shown from the 4th read of the harness shard), and the first read after
    // the end, the reason read that is due, fails once; the next one answers.
    let plane = Arc::new(Plane {
        fail_active: true,
        fail_after_end: 1,
        ..Arc::into_inner(Plane::new(events, early, 4, 0)).unwrap()
    });
    let (out, err) = follow(&plane, interval, Duration::from_millis(5000)).await;
    let reads = plane.run_reads();
    // The first read made once the end is shown is the reason read that is due, and it fails; the read after it answers.
    let at = reads
        .iter()
        .position(|(_, _, ended)| *ended)
        .unwrap_or_else(|| panic!("no read after the end\n{out}\n{err}"));
    assert!(
        reads[..at].iter().skip(1).any(|(_, f, _)| *f),
        "a read for the card failed while the run was active\n{out}\n{err}"
    );
    assert!(reads[at].1, "the due reason read fails once\n{out}\n{err}");
    assert!(
        reads.get(at + 1).is_some_and(|(_, f, _)| !*f),
        "the reason read is made again and answers\n{out}\n{err}"
    );
    // The wait after the failed reason read: the interval doubled once (500 ms); a count that took in the failed reads for the card doubles it
    // at least twice (1,000 ms or more).
    let gap = reads[at + 1].0.duration_since(reads[at].0);
    assert!(
        gap < interval * 3,
        "the wait after one failed reason read: {gap:?}\n{out}\n{err}"
    );
    assert!(
        out.lines()
            .any(|l| l.starts_with(&format!("run {RUN} stalled "))),
        "{out}"
    );
}
