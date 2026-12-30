//! Issue 1466: `ham watch` shows a run the stage holds (`--after`, `--start-at`, a start queued behind the stage's update) as held. Such a
//! run is `active`, stored in the phase `planning`, and its only event is `run.created`, so `ham watch <run> --once` said
//! `run <id> active (planning) agents 0`, the line of a run that plans with no agents. The run's summary says what it waits for
//! (`startWhen`, `updateWaitSince`): `--once` now prints `active (held)` with the words of `ham runs` and a `Next:` line, its JSON carries
//! `"phase": "held"`, the summary's members and `held`, and a follow reads the run once a cycle while it is held and shows the stored
//! phase again once a read finds no condition (the stage launched the run). The run ids are made up.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::http::{ControlPlane, Response, TransportError};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::watch::{WatchOptions, watch, watch_events, watch_once};
use harness_protocol::api::v1::StartWhen;
use harness_protocol::store::UpdateWait;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{Fake, REGION, creds};

/// Made-up run ids in the form of a real one: the run each test follows and the run it waits for.
const RUN: &str = "01K6A0000000000000000000H1";
const BEFORE: &str = "01K6A0000000000000000000H8";
const AT: &str = "2027-01-05T09:00:00Z";
const SINCE: &str = "2026-12-05T16:01:00Z";

fn after_words(run: &str) -> String {
    format!("waits to start when run {run} delivers")
}

fn after_next(run: &str) -> String {
    format!("Next: it starts by itself when run {run} delivers; ham watch {run} follows that run.")
}

const UPDATE_NEXT: &str = "Next: it starts by itself after the stage's update.";

fn update_words() -> String {
    format!("waits for the stage's update (since {SINCE})")
}

// ---- --once against the stand-in stage ---------------------------------------------------------------------------------------------

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 2,
        base: Duration::from_millis(5),
    })
}

/// A run the stage holds: started as every run is (its Run item `active` in the phase `planning`, its one event `run.created`), with the
/// condition and the update's wait as the hold leaves them on its item.
async fn held(fake: &Fake, prompt: &str, when: Option<StartWhen>, since: Option<&str>) -> String {
    let req = serde_json::from_value::<harness_protocol::api::v1::StartDirectRunRequest>(
        json!({"prompt": prompt, "target": {"mode": "s3-only"}, "model": support::MODEL}),
    )
    .unwrap();
    let idem: String = prompt.chars().filter(char::is_ascii_alphanumeric).collect();
    let run = api(fake)
        .start_direct_run(&req, &format!("k-{idem}"))
        .await
        .unwrap()
        .run_id;
    let mut g = fake.mem.inner.lock().unwrap();
    let item = g.runs.get_mut(&run).unwrap();
    item.start_when = when.map(Box::new);
    item.update_wait = since.map(|s| UpdateWait {
        since: s.to_string(),
        behind: None,
    });
    run
}

fn after(run: &str) -> Option<StartWhen> {
    Some(StartWhen {
        at: None,
        after_run: Some(run.to_string()),
    })
}

fn at(t: &str) -> Option<StartWhen> {
    Some(StartWhen {
        at: Some(t.to_string()),
        after_run: None,
    })
}

async fn once_text(fake: &Fake, run: &str) -> Vec<String> {
    let mut out = Vec::new();
    watch_once(&api(fake), run, false, &mut out).await.unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

/// The first two lines of `lines`, as many as there are.
fn first_two(lines: &[String]) -> Vec<String> {
    lines.iter().take(2).cloned().collect()
}

async fn once_json(fake: &Fake, run: &str) -> Value {
    let mut out = Vec::new();
    watch_once(&api(fake), run, true, &mut out).await.unwrap();
    serde_json::from_slice::<Value>(&out).unwrap()["run"].clone()
}

/// The last line of `ham watch <run> --events --json`: the line `--once --json` prints for the same read.
async fn events_json_last(fake: &Fake, run: &str) -> Value {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    watch_events(&api(fake), run, true, None, &mut out, &mut err)
        .await
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    serde_json::from_str::<Value>(text.lines().last().unwrap()).unwrap()["run"].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1466_once_text_after_run() {
    let fake = Fake::start().await;
    let run = held(&fake, "Wait for the run before", after(BEFORE), None).await;
    let lines = once_text(&fake, &run).await;
    assert_eq!(
        lines.first().map(String::as_str),
        Some(
            format!(
                "run {run} active (held) agents 0 \u{b7} {}",
                after_words(BEFORE)
            )
            .as_str()
        ),
        "{lines:?}"
    );
    assert_eq!(lines.get(1), Some(&after_next(BEFORE)), "{lines:?}");
    assert!(lines.iter().all(|l| !l.contains("planning")), "{lines:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1466_once_text_time_and_update() {
    let fake = Fake::start().await;
    let timed = held(&fake, "Wait for a time", at(AT), None).await;
    let lines = once_text(&fake, &timed).await;
    assert_eq!(
        first_two(&lines),
        [
            format!("run {timed} active (held) agents 0 \u{b7} waits to start at {AT}"),
            format!("Next: it starts by itself at {AT}."),
        ],
        "{lines:?}"
    );
    // A start queued behind the update: the stage holds an empty condition beside the wait (the summary leaves the empty one out).
    let queued = held(
        &fake,
        "Wait for the update",
        Some(StartWhen {
            at: None,
            after_run: None,
        }),
        Some(SINCE),
    )
    .await;
    let lines = once_text(&fake, &queued).await;
    assert_eq!(
        first_two(&lines),
        [
            format!(
                "run {queued} active (held) agents 0 \u{b7} {}",
                update_words()
            ),
            UPDATE_NEXT.to_string(),
        ],
        "{lines:?}"
    );
    // Both: the update's words win in both lines.
    let both = held(&fake, "Wait for both", after(BEFORE), Some(SINCE)).await;
    let lines = once_text(&fake, &both).await;
    assert_eq!(
        first_two(&lines),
        [
            format!(
                "run {both} active (held) agents 0 \u{b7} {}",
                update_words()
            ),
            UPDATE_NEXT.to_string(),
        ],
        "{lines:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1466_once_json() {
    let fake = Fake::start().await;
    let run = held(&fake, "Wait in JSON", after(BEFORE), None).await;
    for v in [
        once_json(&fake, &run).await,
        events_json_last(&fake, &run).await,
    ] {
        assert_eq!(v["phase"], "held", "{v}");
        assert_eq!(v["status"], "active", "{v}");
        assert_eq!(v["startWhen"], json!({"afterRun": BEFORE}), "{v}");
        assert!(v.get("updateWaitSince").is_none(), "{v}");
        assert_eq!(
            v["held"],
            json!({"words": after_words(BEFORE), "next": after_next(BEFORE)}),
            "{v}"
        );
    }
    let both = held(&fake, "Wait in JSON for both", at(AT), Some(SINCE)).await;
    let v = once_json(&fake, &both).await;
    assert_eq!(v["phase"], "held", "{v}");
    assert_eq!(v["startWhen"], json!({"at": AT}), "{v}");
    assert_eq!(v["updateWaitSince"], SINCE, "{v}");
    assert_eq!(
        v["held"],
        json!({"words": update_words(), "next": UPDATE_NEXT}),
        "{v}"
    );
    // The text line and the JSON say the same.
    let lines = once_text(&fake, &both).await;
    assert!(
        lines[0].ends_with(&format!("\u{b7} {}", v["held"]["words"].as_str().unwrap())),
        "{lines:?}"
    );
    assert_eq!(lines[1], v["held"]["next"].as_str().unwrap());
}

/// The events give no status yet (a stage whose `run.created` is not read yet): the hold still reads `active (held)`, in text and JSON.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1466_once_json_without_a_status_from_the_events() {
    let fake = Fake::start().await;
    let run = held(&fake, "Wait with no events", after(BEFORE), None).await;
    fake.mem
        .inner
        .lock()
        .unwrap()
        .events
        .retain(|e| e.run_id != run);
    let v = once_json(&fake, &run).await;
    assert_eq!(v["status"], "active", "{v}");
    assert_eq!(v["phase"], "held", "{v}");
    assert_eq!(v["held"]["words"], after_words(BEFORE), "{v}");
    let lines = once_text(&fake, &run).await;
    assert_eq!(
        lines[0],
        format!(
            "run {run} active (held) agents 0 \u{b7} {}",
            after_words(BEFORE)
        )
    );
}

// ---- the follow against a scripted stage -------------------------------------------------------------------------------------------

/// One answer of `GET /v1/runs/{id}`: the summary's extra members, or a failure.
#[derive(Clone)]
enum Read {
    Summary(&'static str, Value),
    Fail,
    /// The summary, after this many milliseconds.
    Late(u64, &'static str, Value),
}

fn held_after() -> Read {
    Read::Summary("active", json!({"startWhen": {"afterRun": BEFORE}}))
}

fn released() -> Read {
    Read::Summary("active", json!({}))
}

/// A stage that answers the run's reads from a script, its harness shard with `run.created` and, from the cycle `end_at` (counted in
/// reads of the harness shard), the events of `end`; every other shard is empty and the messages route is missing. It notes each call.
struct Scripted {
    reads: Mutex<std::collections::VecDeque<Read>>,
    last: Mutex<Read>,
    end_at: usize,
    end: Vec<Value>,
    calls: Mutex<Vec<String>>,
}

fn ev(id: &str, ty: &str, payload: Value) -> Value {
    json!({
        "schemaVersion": 1, "eventId": id, "runId": RUN, "seq": 0,
        "ts": "2026-12-20T09:00:00Z", "type": ty, "authority": "harness",
        "payload": {"kind": "inline", "value": payload}
    })
}

fn detail(status: &str, extra: &Value) -> Value {
    let mut s = json!({
        "runId": RUN, "status": status, "phase": "planning", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-20T09:00:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test",
    });
    for (k, x) in extra.as_object().unwrap() {
        s[k] = x.clone();
    }
    json!({"summary": s, "tokensUsed": 0, "costUsd": 0.0})
}

fn cleared_end() -> Vec<Value> {
    vec![ev(
        "01M54NWP1ZZZZZZZZZZZZZZZZZ",
        "goal.status",
        json!({"status": "cleared", "phase": "planning"}),
    )]
}

impl Scripted {
    fn new(reads: Vec<Read>, end_at: usize, end: Vec<Value>) -> Arc<Self> {
        let last = reads.last().cloned().unwrap_or_else(released);
        Arc::new(Self {
            reads: Mutex::new(reads.into()),
            last: Mutex::new(last),
            end_at,
            end,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn harness_reads(&self) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.as_str() == "events0")
            .count()
    }

    /// The calls as `run` (a read of the run) and `events0` (a read of the harness shard, one per cycle).
    fn trace(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

fn reply(status: u16, body: &Value) -> Result<Response, TransportError> {
    Ok(Response {
        status,
        headers: BTreeMap::new(),
        body: serde_json::to_vec(body).unwrap(),
    })
}

impl ControlPlane for Scripted {
    async fn call(
        &self,
        _method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        if path == format!("/v1/runs/{RUN}") {
            self.calls.lock().unwrap().push("run".into());
            let next = self.reads.lock().unwrap().pop_front();
            let read = match next {
                Some(r) => {
                    if let Read::Summary(..) = r {
                        *self.last.lock().unwrap() = r.clone();
                    }
                    r
                }
                None => self.last.lock().unwrap().clone(),
            };
            return match read {
                Read::Summary(status, extra) => reply(200, &detail(status, &extra)),
                Read::Late(ms, status, extra) => {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    reply(200, &detail(status, &extra))
                }
                Read::Fail => reply(
                    500,
                    &json!({"code": "internal", "message": "the run could not be read"}),
                ),
            };
        }
        if path.starts_with(&format!("/v1/runs/{RUN}/events?shard=0")) {
            self.calls.lock().unwrap().push("events0".into());
            let n = self.harness_reads();
            let mut events = vec![ev(
                "01M54NV70TDDBYBP3FF9SJ9HY3",
                "run.created",
                json!({"target": {"mode": "s3-only"}}),
            )];
            if n >= self.end_at {
                events.extend(self.end.iter().cloned());
            }
            let after = path.split("after=").nth(1).map(str::to_string);
            events.retain(|e| {
                after
                    .as_deref()
                    .is_none_or(|a| e["eventId"].as_str().unwrap() > a)
            });
            let next = events.last().map(|e| e["eventId"].clone());
            return reply(200, &json!({"events": events, "nextAfter": next}));
        }
        if path.contains("/events?shard=") {
            return reply(200, &json!({"events": []}));
        }
        reply(404, &json!({"code": "not-found", "message": path}))
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        unreachable!("a follow without a download fetches nothing")
    }
}

/// A followed `ham watch` of `RUN` against `stage`, without the download: standard output and standard error.
async fn follow(stage: &Arc<Scripted>, json: bool) -> (Vec<String>, String) {
    let api = Api::new(stage.clone()).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    let opts = WatchOptions {
        interval: Duration::from_millis(15),
        json,
        download_dir: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    watch(&api, RUN, &opts, &mut out, &mut err).await.unwrap();
    (
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect(),
        String::from_utf8(err).unwrap(),
    )
}

/// The reads of the run in each cycle of the follow (the reads before the first cycle are the owner check): at most one each.
fn reads_per_cycle(trace: &[String]) -> Vec<usize> {
    let mut cycles = Vec::new();
    for c in trace {
        match c.as_str() {
            "events0" => cycles.push(0),
            "run" => {
                if let Some(n) = cycles.last_mut() {
                    *n += 1;
                }
            }
            _ => {}
        }
    }
    cycles
}

fn next_lines(lines: &[String]) -> usize {
    lines.iter().filter(|l| l.starts_with("Next: ")).count()
}

/// Every `Next:` line follows the held status line it belongs to.
fn next_follows_its_line(lines: &[String]) {
    for (i, l) in lines.iter().enumerate() {
        if l.starts_with("Next: ") {
            assert!(i > 0, "{lines:?}");
            assert!(
                lines[i - 1].starts_with(&format!("run {RUN} active (held) agents 0 \u{b7} ")),
                "{lines:?}"
            );
        }
    }
}

fn held_line(words: &str) -> String {
    format!("run {RUN} active (held) agents 0 \u{b7} {words}")
}

fn planning_line() -> String {
    format!("run {RUN} active (planning) agents 0")
}

fn cleared_line() -> String {
    format!("run {RUN} cleared (planning) agents 0")
}

/// Held at the owner check and the first cycle, launched at the second (the read finds no condition; no event comes with it), idle, then
/// cleared at the fifth cycle so that the follow ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1466_follow_release_and_read_budget() {
    let script = || vec![held_after(), held_after(), released()];
    let stage = Scripted::new(script(), 5, cleared_end());
    let (lines, err) = follow(&stage, false).await;
    assert_eq!(
        lines,
        [
            held_line(&after_words(BEFORE)),
            after_next(BEFORE),
            planning_line(),
            cleared_line()
        ],
        "stderr: {err}"
    );
    let cycles = reads_per_cycle(&stage.trace());
    assert!(cycles.len() >= 5, "{cycles:?}");
    assert!(cycles.iter().all(|n| *n <= 1), "{cycles:?}");
    // The owner check reads the first answer; the first two cycles read the next two (held, then no condition); none after the read
    // without the condition, but the one read of the card after the follow.
    assert_eq!(cycles[..2], [1, 1], "{cycles:?}");
    let (last, between) = cycles[2..].split_last().unwrap();
    assert!(between.iter().all(|n| *n == 0), "{cycles:?}");
    assert_eq!(*last, 1, "the card's read: {cycles:?}");
    // The same in JSON: one held line, then the stored phase.
    let stage = Scripted::new(script(), 5, cleared_end());
    let (lines, _) = follow(&stage, true).await;
    let views: Vec<Value> = lines
        .iter()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["run"].clone())
        .collect();
    assert_eq!(views[0]["phase"], "held", "{lines:?}");
    assert_eq!(views[0]["status"], "active", "{lines:?}");
    assert_eq!(
        views[0]["startWhen"],
        json!({"afterRun": BEFORE}),
        "{lines:?}"
    );
    assert_eq!(
        views[0]["held"],
        json!({"words": after_words(BEFORE), "next": after_next(BEFORE)}),
        "{lines:?}"
    );
    assert_eq!(
        views.iter().filter(|v| v["phase"] == "held").count(),
        1,
        "{lines:?}"
    );
    assert_eq!(views[1]["phase"], "planning", "{lines:?}");
    for v in &views[1..] {
        assert!(v.get("held").is_none(), "{v}");
        assert!(v.get("startWhen").is_none(), "{v}");
    }
    assert!(reads_per_cycle(&stage.trace()).iter().all(|n| *n <= 1));
    // A run whose first read shows no condition: no read for the hold at all, the owner check and the card's read only.
    let stage = Scripted::new(vec![released()], 3, cleared_end());
    let (lines, _) = follow(&stage, false).await;
    assert_eq!(lines, [planning_line(), cleared_line()]);
    let reads = stage.trace().iter().filter(|c| c.as_str() == "run").count();
    assert_eq!(reads, 2, "{:?}", stage.trace());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1466_follow_failed_reads() {
    let stage = Scripted::new(
        vec![
            held_after(),
            held_after(),
            Read::Fail,
            Read::Fail,
            held_after(),
            Read::Fail,
            released(),
        ],
        9,
        cleared_end(),
    );
    let (lines, err) = follow(&stage, false).await;
    assert_eq!(
        lines,
        [
            held_line(&after_words(BEFORE)),
            after_next(BEFORE),
            planning_line(),
            cleared_line()
        ],
        "stderr: {err}"
    );
    let warnings: Vec<&str> = err
        .lines()
        .filter(|l| l.starts_with("ham: reading the run: "))
        .collect();
    assert_eq!(warnings.len(), 2, "one per run of failures: {err}");
    let cycles = reads_per_cycle(&stage.trace());
    assert!(cycles.iter().all(|n| *n <= 1), "{cycles:?}");
    assert_eq!(cycles[..6], [1, 1, 1, 1, 1, 1], "{cycles:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1466_follow_changed_wait() {
    let timed = Read::Summary("active", json!({"startWhen": {"at": AT}}));
    let queued = Read::Summary(
        "active",
        json!({"startWhen": {"at": AT}, "updateWaitSince": SINCE}),
    );
    let stage = Scripted::new(
        vec![
            timed.clone(),
            timed.clone(),
            timed,
            queued.clone(),
            queued,
            released(),
        ],
        8,
        cleared_end(),
    );
    let (lines, err) = follow(&stage, false).await;
    assert_eq!(
        lines,
        [
            held_line(&format!("waits to start at {AT}")),
            format!("Next: it starts by itself at {AT}."),
            held_line(&update_words()),
            UPDATE_NEXT.to_string(),
            planning_line(),
            cleared_line(),
        ],
        "stderr: {err}"
    );
    next_follows_its_line(&lines);
}

/// The hold-back: the run leaves its hold, stalls in its delivery and ends in one read, and the read of its reason fails, so the
/// follow holds the status line back. No `Next:` line is written without the held status line it belongs to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1466_follow_changed_wait_and_the_line_held_back() {
    let stopped = "provider_error: the model provider stopped the run";
    let end = vec![
        ev(
            "01M54NWP1ZZZZZZZZZZZZZZZZY",
            "goal.status",
            json!({"status": "stalled", "phase": "delivering"}),
        ),
        ev(
            "01M54NWP1ZZZZZZZZZZZZZZZZZ",
            "run.completed",
            json!({"status": "stalled", "outcome": "stopped_provider_error", "label": "the model provider failed"}),
        ),
    ];
    let stage = Scripted::new(
        vec![
            held_after(),
            held_after(),
            Read::Fail,
            Read::Summary("stalled", json!({"statusReason": stopped})),
        ],
        2,
        end,
    );
    let (lines, err) = follow(&stage, false).await;
    assert_eq!(
        lines[0],
        held_line(&after_words(BEFORE)),
        "{lines:?}\n{err}"
    );
    assert_eq!(next_lines(&lines), 1, "{lines:?}");
    next_follows_its_line(&lines);
    assert!(
        lines.iter().any(|l| l.starts_with(&format!(
            "run {RUN} stalled (provider stopped it; work so far saved) agents 0"
        ))),
        "{lines:?}"
    );
}

// ---- what does not change ----------------------------------------------------------------------------------------------------------

/// The members of the `--once --json` view of a started run (no condition): the base's members, no `held`, no `startWhen`.
const STARTED_MEMBERS: [&str; 16] = [
    "agents",
    "blocked",
    "completed",
    "copyLate",
    "createdAt",
    "lastActivity",
    "name",
    "nameSource",
    "phase",
    "prUrl",
    "runId",
    "status",
    "tags",
    "target",
    "untrusted",
    "zip",
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1466_not_held_is_unchanged() {
    let fake = Fake::start().await;
    // A started run, and a run whose stored condition is empty with no wait for the update (the summary carries no `startWhen`).
    for (prompt, when) in [
        ("Work at once", None),
        (
            "Work with an empty condition",
            Some(StartWhen {
                at: None,
                after_run: None,
            }),
        ),
    ] {
        let run = held(&fake, prompt, when, None).await;
        let lines = once_text(&fake, &run).await;
        assert_eq!(
            lines,
            [format!("run {run} active (planning) agents 0")],
            "{prompt}"
        );
        let v = once_json(&fake, &run).await;
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, STARTED_MEMBERS, "{prompt}: {v}");
        assert_eq!(v["phase"], "planning", "{v}");
        assert_eq!(v["status"], "active", "{v}");
    }
    // The view of a run with an empty condition is the view of a started run, member for member: only the run's own facts differ.
    let started = held(&fake, "Compare a started run", None, None).await;
    let empty = held(
        &fake,
        "Compare an empty condition",
        Some(StartWhen {
            at: None,
            after_run: None,
        }),
        None,
    )
    .await;
    let (mut a, mut b) = (
        once_json(&fake, &started).await,
        once_json(&fake, &empty).await,
    );
    for v in [&mut a, &mut b] {
        for own in ["runId", "name", "createdAt", "lastActivity"] {
            v.as_object_mut().unwrap().remove(own);
        }
    }
    assert_eq!(a, b);
    // A stage that sends an empty condition as it stores it (control-api leaves it out): no hold, and no read for it.
    let stage = Scripted::new(
        vec![Read::Summary("active", json!({"startWhen": {}}))],
        3,
        cleared_end(),
    );
    let (lines, _) = follow(&stage, false).await;
    assert_eq!(lines, [planning_line(), cleared_line()]);
    let (mut json_lines, _) = follow(
        &Scripted::new(
            vec![Read::Summary("active", json!({"startWhen": {}}))],
            3,
            cleared_end(),
        ),
        true,
    )
    .await;
    let first: Value = serde_json::from_str(&json_lines.remove(0)).unwrap();
    assert_eq!(first["run"]["phase"], "planning", "{first}");
    assert!(first["run"].get("held").is_none(), "{first}");
    // `ham runs` of held runs: the base's line and JSON.
    let row = |status: &str, extra: Value| {
        let mut v = json!({
            "runId": RUN, "status": status, "phase": "planning", "target": {"mode": "s3-only"},
            "createdAt": "2026-12-08T19:40:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test",
        });
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        serde_json::from_value::<harness_protocol::api::v1::RunSummary>(v).unwrap()
    };
    for (status, extra, want) in [
        (
            "active",
            json!({"startWhen": {"afterRun": BEFORE}}),
            format!("active (held) \u{b7} {}", after_words(BEFORE)),
        ),
        (
            "active",
            json!({"startWhen": {"at": AT}}),
            format!("active (held) \u{b7} waits to start at {AT}"),
        ),
        (
            "active",
            json!({"updateWaitSince": SINCE}),
            format!("active (held) \u{b7} {}", update_words()),
        ),
        (
            "blocked",
            json!({"startWhen": {"afterRun": BEFORE}}),
            format!("blocked (did not start) \u{b7} did not start (waited for run {BEFORE})"),
        ),
    ] {
        let line = ham::cli::runs_line(&row(status, extra.clone()));
        assert_eq!(
            line,
            format!("{RUN}  {want}  s3-only  2026-12-08T19:40:00Z")
        );
        let v = ham::cli::run_json(&ham_core::run_index::RunRow::new(
            row(status, extra.clone()),
            None,
        ));
        let mut want = serde_json::to_value(row(status, extra)).unwrap();
        want["phase"] = json!("held");
        // Issue 1504: a run that did not start says so, with what it waited for as its reason.
        if status == "blocked" {
            want["phase"] = json!("did not start");
            want["statusReason"] =
                json!(format!("blocked: did not start (waited for run {BEFORE})"));
        }
        assert_eq!(v, want);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1466_ended_runs_show_no_hold() {
    let fake = Fake::start().await;
    for (status, phase) in [("blocked", "did not start"), ("cleared", "planning")] {
        let run = held(&fake, &format!("Never start {status}"), after(BEFORE), None).await;
        {
            let mut g = fake.mem.inner.lock().unwrap();
            g.runs.get_mut(&run).unwrap().status = serde_json::from_value(json!(status)).unwrap();
        }
        fake.mem.harness(
            &run,
            harness_protocol::envelope::EventType::GoalStatus,
            json!({"status": status, "phase": "planning"}),
        );
        let lines = once_text(&fake, &run).await;
        assert_eq!(
            lines,
            [format!("run {run} {status} ({phase}) agents 0")],
            "{lines:?}"
        );
        let v = once_json(&fake, &run).await;
        assert_eq!(v["phase"], phase, "{v}");
        assert_eq!(v["status"], status, "{v}");
        assert!(v.get("held").is_none(), "{v}");
        assert!(v.get("startWhen").is_none(), "{v}");
    }
    // A follow whose read still says held while the run's events say it was cleared: no hold, and no read after the events said so.
    let stage = Scripted::new(vec![held_after()], 2, cleared_end());
    let (lines, _) = follow(&stage, false).await;
    assert_eq!(
        lines,
        [
            held_line(&after_words(BEFORE)),
            after_next(BEFORE),
            cleared_line()
        ]
    );
    let cycles = reads_per_cycle(&stage.trace());
    let (last, cycles) = cycles.split_last().unwrap();
    assert_eq!(*last, 1, "the card's read");
    assert_eq!(cycles[0], 1, "{cycles:?}");
    assert!(cycles[1..].iter().all(|n| *n == 0), "{cycles:?}");
}

/// A read for the hold that does not answer within its bound (`message_states::READ_BOUND`, 2 s) is a failed read: one warning, the hold
/// stays, and the follow goes on to the next cycle; the read that answers next takes the hold off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1466_follow_a_hold_read_that_does_not_answer() {
    let late = Read::Late(3_000, "active", json!({"startWhen": {"afterRun": BEFORE}}));
    let stage = Scripted::new(vec![held_after(), late, released()], 4, cleared_end());
    let began = std::time::Instant::now();
    let (lines, err) = follow(&stage, false).await;
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(
        lines,
        [
            held_line(&after_words(BEFORE)),
            after_next(BEFORE),
            planning_line(),
            cleared_line()
        ],
        "stderr: {err}"
    );
    let warnings: Vec<&str> = err
        .lines()
        .filter(|l| l.starts_with("ham: reading the run: "))
        .collect();
    assert_eq!(
        warnings,
        ["ham: reading the run: no answer within 2 s"],
        "{err}"
    );
}
