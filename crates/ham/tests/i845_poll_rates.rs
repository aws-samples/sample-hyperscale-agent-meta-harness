//! Issue 845: how many requests `ham watch` and the terminal app send per second for one run, per phase of the run, measured on the real
//! read code against a scripted control plane with a virtual clock. Each test prints one line per client and phase,
//! `I845-RATE <client> <phase> requests=<n> seconds=<s> per_second=<x.xx>`, and one `I845-ROUTE` line per route, and asserts that each count
//! is at most its pin. The pins are the counts this test measured on release 5.73: the target is that no client
//! sends more than that release in any phase, unless a change moves a pin on purpose. A lower target waits for a live count on a stage.
//!
//! The run: `run.created`, `session.started` (agent `direct`, a model named) and `goal.status` at 0 s; phase `open`, 0 to 600 s: an
//! agent event every 2 s on the direct agent's shard (`turn.progress`, and every 60th a `turn.ended`, one goal-check round every two
//! minutes); phase `silent`, 600 to 2,400 s: the run is open and nothing new arrives; phase `ended`, 2,400 to 3,000 s: `goal.status`
//! complete and `run.completed` at 2,400 s, nothing after. A request belongs to the phase in which its cycle or tick began. `ham watch`
//! ends at the first cycle that reads the end, so its `ended` count is that cycle; the terminal app keeps the run screen open and reads on.
//!
//! What the two drivers cover:
//! - `watch`: the loop of `watch_inner` (`crates/ham/src/watch.rs`): `Api::poll_with` with `PollPlan::new(FOCUSED_POLL)`, the read of the
//!   run's messages (`WatchMemo::refresh`, every 5 s and once when the run has finished), the wait `plan.interval()` while the run is open
//!   and `FOCUSED_POLL` once it has finished, and the end of the loop when the run has finished with its label. Not covered: the first
//!   `get_run` of the owner check, the reads of the run's reason (`reason_due`: only a stalled run in its delivery phase, which this run
//!   never is), the waits after a failed read, and what follows the loop (the zip download, the card's `get_run` and, with `--json`, the
//!   head read of `finalMessage`). Each is one request per watch or per failure, not a rate.
//! - `tui`: `App` on the run screen (`open_run`), one `tick()` per virtual second; every request effect it returns is performed through
//!   `ham::tui::perform` on the scripted plane and its message fed back to `App::update`, whose effects are performed in the same second.
//!   The run screen makes no read of the Runs list (`App::tick` refreshes the list only on the Runs screen), so no read of the limits
//!   happens there: the event loop of `ham::tui::run` reads the limits only beside a read of the Runs list, at most once per
//!   `LIMITS_EVERY_S` (30 s, `crates/ham/src/tui/app.rs`, not public). The `GET /v1/runs` of the run screen's route lines is the read of the
//!   run's name (`Effect::ReadRunName`: one page filtered to the run id while the run is young), which brings no read of the limits. This
//!   driver keeps that rule, so a Runs-list read that a later change brings to the run screen is counted with its limits read. Not
//!   covered: the Runs screen and its list refresh, the look for a newer release (a git call, no request to the stage), keys and the
//!   mouse, and an open run's second backend.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, Retry};
use ham::cli::FOCUSED_POLL;
use ham::http::{ControlPlane, Response, TransportError};
use ham::message_states::WatchMemo;
use ham::tui::ext::Job;
use ham::tui::{App, DirectSettings, Effect, perform};
use ham::watch::{COMPLETED_SETTLE, awaiting_completed, finished};
use ham_core::poll::PollPlan;
use ham_core::state::RunState;
use harness_protocol::envelope::Authority;
use harness_protocol::store::event_shard;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const RUN: &str = "01M5A00000000000000000R845";
const AGENT: &str = "direct";
const ARN: &str = "arn:aws:sts::111122223333:assumed-role/Admin/tester";
const CREATED: &str = "2026-11-12T10:00:00Z";

/// The phases: name, first second, seconds.
const PHASES: [(&str, u64, u64); 3] = [
    ("open", 0, 600),
    ("silent", 600, 1_800),
    ("ended", 2_400, 600),
];
/// The end of the measurement and the second the run ends at.
const END_S: u64 = 3_000;
const ENDED_AT_S: u64 = 2_400;
/// The agent writes an event every this many seconds while the run is open; every [`TURN_EVERY`]th is a turn end.
const AGENT_EVERY_S: u64 = 2;
const TURN_EVERY: u64 = 60;
/// The seconds between two reads of the limits beside a read of the Runs list (`LIMITS_EVERY_S`, `crates/ham/src/tui/app.rs`).
const LIMITS_EVERY_S: u64 = 30;

/// The pins: the counts measured on release 5.73 (client, phase, requests).
const PINS: [(&str, &str, usize); 6] = [
    ("watch", "open", 1_920),
    ("watch", "silent", 2_886),
    ("watch", "ended", 33),
    ("tui", "open", 2_018),
    ("tui", "silent", 3_126),
    ("tui", "ended", 850),
];

/// The phase a second belongs to.
fn phase_of(t: u64) -> &'static str {
    PHASES
        .iter()
        .rev()
        .find(|(_, from, _)| t >= *from)
        .map_or("open", |(name, _, _)| name)
}

fn event_id(n: u64) -> String {
    format!("01K6A0000000000000{n:08}")
}

fn envelope(n: u64, at: u64, ty: &str, agent: bool, payload: Value) -> Value {
    let mut e = json!({
        "schemaVersion": 1, "eventId": event_id(n), "runId": RUN, "seq": n,
        "ts": format!("2026-11-12T{:02}:{:02}:{:02}Z", 10 + at / 3_600, at / 60 % 60, at % 60),
        "type": ty, "authority": if agent { "agent" } else { "harness" },
        "payload": {"kind": "inline", "value": payload}
    });
    if agent {
        e["agentId"] = json!(AGENT);
    }
    e
}

/// The run's events: (the second it is committed at, its shard, the envelope).
fn script() -> Vec<(u64, u8, Value)> {
    let agent_shard = event_shard(Authority::Agent, Some(AGENT));
    let mut n = 0;
    let mut next = || {
        n += 1;
        n
    };
    let mut out = vec![
        (
            0,
            0,
            envelope(
                next(),
                0,
                "run.created",
                false,
                json!({"target": {"mode": "s3-only"}}),
            ),
        ),
        (
            0,
            0,
            envelope(
                next(),
                0,
                "session.started",
                false,
                json!({"agentId": AGENT, "engine": "cline", "modelId": "global.anthropic.claude-sonnet-5-5"}),
            ),
        ),
        (
            0,
            0,
            envelope(
                next(),
                0,
                "goal.status",
                false,
                json!({"status": "active", "phase": "green"}),
            ),
        ),
    ];
    let mut k = 0;
    let mut at = AGENT_EVERY_S;
    while at < PHASES[0].2 {
        k += 1;
        let turn = k / TURN_EVERY + 1;
        let e = if k % TURN_EVERY == 0 {
            envelope(
                next(),
                at,
                "turn.ended",
                true,
                json!({"turn": turn - 1, "summary": "done with this round"}),
            )
        } else {
            envelope(
                next(),
                at,
                "turn.progress",
                true,
                json!({"turn": turn, "kind": "message", "text": "working"}),
            )
        };
        out.push((at, agent_shard, e));
        at += AGENT_EVERY_S;
    }
    out.push((
        ENDED_AT_S,
        0,
        envelope(
            next(),
            ENDED_AT_S,
            "goal.status",
            false,
            json!({"status": "complete", "phase": "delivering"}),
        ),
    ));
    out.push((
        ENDED_AT_S,
        0,
        envelope(
            next(),
            ENDED_AT_S,
            "run.completed",
            false,
            json!({"status": "complete", "outcome": "reported_done", "label": "Cline reported done"}),
        ),
    ));
    out
}

/// A control plane for one made-up run that answers by route and records every request with the second it was sent at.
struct Stage {
    now: Mutex<u64>,
    events: Vec<(u64, u8, Value)>,
    calls: Mutex<Vec<(u64, String)>>,
}

impl Stage {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            now: Mutex::new(0),
            events: script(),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn set_now(&self, t: u64) {
        *self.now.lock().unwrap() = t;
    }

    fn now(&self) -> u64 {
        *self.now.lock().unwrap()
    }

    fn ended(&self) -> bool {
        self.now() >= ENDED_AT_S
    }

    fn status(&self) -> &'static str {
        if self.ended() { "complete" } else { "active" }
    }

    fn summary(&self) -> Value {
        json!({"runId": RUN, "status": self.status(), "phase": "green", "target": {"mode": "s3-only"},
               "createdAt": CREATED, "ownerPrincipalArn": ARN})
    }

    fn events_page(&self, query: &str) -> Value {
        let param = |k: &str| {
            query
                .split('&')
                .find_map(|p| p.strip_prefix(&format!("{k}=")))
                .map(str::to_string)
        };
        let shard: u8 = param("shard").and_then(|s| s.parse().ok()).unwrap_or(0);
        let after = param("after");
        let now = self.now();
        let events: Vec<Value> = self
            .events
            .iter()
            .filter(|(at, s, e)| {
                *at <= now
                    && *s == shard
                    && after
                        .as_deref()
                        .is_none_or(|a| e["eventId"].as_str().unwrap() > a)
            })
            .map(|(_, _, e)| e.clone())
            .collect();
        let next_after = events
            .last()
            .map(|e| e["eventId"].clone())
            .or(after.map(Value::String));
        json!({"events": events, "nextAfter": next_after})
    }

    fn answer(&self, path: &str) -> (u16, Value) {
        let (route, query) = path.split_once('?').unwrap_or((path, ""));
        let runs = "/v1/runs";
        let this = format!("/v1/runs/{RUN}");
        if route == format!("{this}/events") {
            (200, self.events_page(query))
        } else if route == format!("{this}/messages") {
            (
                200,
                json!({"runId": RUN, "messages": [], "admission": "open", "epoch": "s-1", "epochNo": 1, "watermark": 0}),
            )
        } else if route == format!("{this}/transcript") {
            // A live run has a place to poll from; an ended run has been read whole.
            let mut page = json!({"runId": RUN, "state": if self.ended() { "complete" } else { "live" },
                                  "records": [], "gaps": [], "completeness": [], "more": false, "skippedKeys": 0});
            if !self.ended() {
                page["next"] = json!("cursor-1");
            }
            (200, page)
        } else if route == this {
            (
                200,
                json!({"summary": self.summary(), "objective": "Measure the polling", "tokensUsed": 0, "costUsd": 0.0}),
            )
        } else if route == runs {
            let mut row = self.summary();
            row["title"] = json!("Measure the polling");
            row["name"] = json!("Measure the polling");
            row["nameSource"] = json!("seed");
            (200, json!({"runs": [row]}))
        } else if route == "/v1/limits" {
            (200, json!({"limits": [], "throttled": []}))
        } else {
            (
                404,
                json!({"code": "not-found", "message": "no such route in this stand-in"}),
            )
        }
    }

    /// The requests sent so far, from `from` on: (second, route).
    fn calls_since(&self, from: usize) -> Vec<(u64, String)> {
        self.calls.lock().unwrap()[from..].to_vec()
    }

    fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

/// A route without its query and with the run id as `{runId}`; an events read names its shard class (`0`, `agent` or `other`).
fn route(method: &str, path: &str) -> String {
    let (p, q) = path.split_once('?').unwrap_or((path, ""));
    let p = p.replace(RUN, "{runId}");
    if p.ends_with("/events") {
        let shard: u8 = q
            .split('&')
            .find_map(|kv| kv.strip_prefix("shard="))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let class = if shard == 0 {
            "0"
        } else if shard == event_shard(Authority::Agent, Some(AGENT)) {
            "agent"
        } else {
            "other"
        };
        format!("{method} {p} shard={class}")
    } else {
        format!("{method} {p}")
    }
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.calls
            .lock()
            .unwrap()
            .push((self.now(), route(method, path)));
        let (status, body) = self.answer(path);
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body: serde_json::to_vec(&body).unwrap(),
        })
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        self.calls
            .lock()
            .unwrap()
            .push((self.now(), "FETCH".to_string()));
        Err(TransportError::Network(
            "this stand-in serves no download".into(),
        ))
    }
}

fn api(stage: &Arc<Stage>) -> Api<Stage> {
    Api::new(stage.clone()).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    })
}

/// The counts of one client: per phase the requests, and per phase and route the requests.
struct Rates {
    client: &'static str,
    calls: Vec<(u64, String)>,
}

impl Rates {
    fn count(&self, phase: &str) -> usize {
        self.calls
            .iter()
            .filter(|(t, _)| phase_of(*t) == phase)
            .count()
    }

    fn routes(&self, phase: &str) -> BTreeMap<&str, usize> {
        let mut out = BTreeMap::new();
        for (t, r) in &self.calls {
            if phase_of(*t) == phase {
                *out.entry(r.as_str()).or_insert(0) += 1;
            }
        }
        out
    }

    /// Prints the lines of the measurement and asserts each count against its pin.
    fn report_and_pin(&self) {
        let mut over = Vec::new();
        for (phase, _, seconds) in PHASES {
            let n = self.count(phase);
            println!(
                "I845-RATE {} {phase} requests={n} seconds={seconds} per_second={:.2}",
                self.client,
                n as f64 / seconds as f64
            );
            for (r, k) in self.routes(phase) {
                println!("I845-ROUTE {} {phase} {r} {k}", self.client);
            }
            let pin = PINS
                .iter()
                .find(|(c, p, _)| *c == self.client && *p == phase)
                .map(|(_, _, n)| *n)
                .unwrap();
            if n > pin {
                over.push(format!(
                    "{} {phase}: {n} requests, the pin is {pin}",
                    self.client
                ));
            }
        }
        assert!(
            over.is_empty(),
            "a client sends more than release 5.73 did: {over:?}"
        );
    }
}

/// The read loop of `ham watch` (`watch_inner` in `crates/ham/src/watch.rs`) on the virtual clock: the same calls in the same order, with
/// the waits taken from the plan and the options instead of slept.
#[tokio::test(start_paused = true)]
async fn i845_watch_requests_per_phase_are_at_most_the_pins_of_release_5_73() {
    let stage = Stage::new();
    let api = api(&stage);
    let mut state = RunState::new(RUN);
    let mut plan = PollPlan::new(FOCUSED_POLL);
    let mut msgs = WatchMemo::default();
    let mut now = Duration::ZERO;
    let mut ended_at = None;
    while now.as_secs() < END_S {
        stage.set_now(now.as_secs());
        api.poll_with(&mut state, &mut plan, now).await.unwrap();
        let view = state.view();
        let done = finished(&view);
        msgs.refresh(&api, RUN, done, done.then_some(COMPLETED_SETTLE))
            .await;
        let wait = if done {
            if !awaiting_completed(&view) {
                // The loop ends here; what follows it (the download, the card's read of the run) is one request each, not a rate.
                ended_at = Some(now);
                break;
            }
            FOCUSED_POLL
        } else {
            plan.interval()
        };
        tokio::time::advance(wait).await;
        now += wait;
    }
    let ended_at = ended_at.expect("the watch saw the run end");
    assert!(
        ended_at.as_secs() >= ENDED_AT_S && ended_at.as_secs() < ENDED_AT_S + 10,
        "the watch ended {} s in",
        ended_at.as_secs()
    );
    let rates = Rates {
        client: "watch",
        calls: stage.calls_since(0),
    };
    assert!(rates.count("open") > 0 && rates.count("silent") > 0);
    rates.report_and_pin();
}

/// Whether an effect sends requests to the stage (it is performed), sends none (it is dropped: a bell, a notification) or is one this
/// measurement does not expect on the run screen (the test fails and names it, so a new request is never left out unseen).
enum Kind {
    Request,
    Silent,
    Unexpected,
}

fn kind(e: &Effect) -> Kind {
    match e {
        Effect::Poll { .. }
        | Effect::LoadDetail { .. }
        | Effect::ReadRunName { .. }
        | Effect::RefreshRuns(_)
        | Effect::LoadRuns
        | Effect::ReadLimits
        | Effect::Download { .. }
        | Effect::LoadArtifacts { .. } => Kind::Request,
        Effect::Ext(
            Job::Transcript { .. }
            | Job::Messages { .. }
            | Job::Head { .. }
            | Job::FullPrompt { .. }
            | Job::Search { .. },
        ) => Kind::Request,
        Effect::Bell | Effect::Notify(_) => Kind::Silent,
        _ => Kind::Unexpected,
    }
}

/// Performs `effects` and every effect their answers bring, in the same virtual second, as the event loop of `ham::tui::run` does (it
/// spawns them at once; the app's own in-flight marks keep one read of each kind out at a time). A read of the Runs list brings the read
/// of the limits beside it at most once per [`LIMITS_EVERY_S`].
async fn settle(
    app: &mut App,
    api: &Api<Stage>,
    effects: Vec<Effect>,
    now: u64,
    limits_at: &mut Option<u64>,
    unexpected: &mut Vec<String>,
) {
    let mut queue: VecDeque<Effect> = effects.into();
    while let Some(e) = queue.pop_front() {
        match kind(&e) {
            Kind::Silent => continue,
            Kind::Unexpected => {
                unexpected.push(format!("{e:?}"));
                continue;
            }
            Kind::Request => {}
        }
        let reads_runs = matches!(e, Effect::LoadRuns | Effect::RefreshRuns(_));
        if let Some(msg) = perform(api, &std::env::temp_dir(), e).await {
            queue.extend(app.update(msg));
        }
        if reads_runs && limits_at.is_none_or(|t| now - t >= LIMITS_EVERY_S) {
            *limits_at = Some(now);
            if let Some(msg) = perform(api, &std::env::temp_dir(), Effect::ReadLimits).await {
                queue.extend(app.update(msg));
            }
        }
    }
}

/// The terminal app on the run screen: the run is opened at 0 s and the 1 s timer ticks once per virtual second.
#[tokio::test(start_paused = true)]
async fn i845_tui_requests_per_phase_are_at_most_the_pins_of_release_5_73() {
    let stage = Stage::new();
    let api = api(&stage);
    let created = harness_protocol::common::parse_utc_unix(CREATED).unwrap();
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    let mut limits_at = None;
    let mut unexpected = Vec::new();
    app.set_now(created);
    let opened = app.open_run(RUN);
    settle(&mut app, &api, opened, 0, &mut limits_at, &mut unexpected).await;
    for t in 1..END_S {
        stage.set_now(t);
        app.set_now(created + t as i64);
        tokio::time::advance(Duration::from_secs(1)).await;
        let effects = app.tick();
        settle(&mut app, &api, effects, t, &mut limits_at, &mut unexpected).await;
    }
    assert!(
        unexpected.is_empty(),
        "effects this measurement does not perform: {unexpected:?}"
    );
    let view = app.view().unwrap();
    assert!(view.completed, "the app read the end of the run");
    let rates = Rates {
        client: "tui",
        calls: stage.calls_since(0),
    };
    assert!(stage.count() == rates.calls.len());
    // The run screen makes no read of the Runs list, so it sends no read of the limits: its `GET /v1/runs` reads are the reads of the
    // run's name, sent only while the run is young (`WATCH_SECS`, 60 s, `crates/ham/src/tui/run_name.rs`, not public; the read that is
    // due at 60 s is the last, so none starts after it).
    assert!(
        rates.calls.iter().all(|(_, r)| r != "GET /v1/limits"),
        "the run screen read the limits"
    );
    let list_reads: Vec<u64> = rates
        .calls
        .iter()
        .filter(|(_, r)| r == "GET /v1/runs")
        .map(|(t, _)| *t)
        .collect();
    assert!(
        !list_reads.is_empty() && list_reads.iter().all(|t| *t <= 60),
        "the run screen's reads of the list are the run-name reads of a young run: {list_reads:?}"
    );
    rates.report_and_pin();
}
