//! Issue 1420, the review of run D1402fixfix, finding 3, on the Runs screen and in `ham runs --json`: a run that waits a pause after a start
//! that never ran reads as paused (`session paused` in the STATUS cell, the gap `paused`), never as a lost session. The words come from
//! the row's own `pause` member (the session the pause comes before and when it ends) and, for the run the app watched last, from that
//! run's view while its last read is fresh.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::tagsfx;

use crossterm::event::KeyCode;
use ham::api::{Api, Retry};
use ham::cli::{ExecContext, run_captured};
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::{App, DirectSettings, Msg, Screen};
use ham_core::command::parse;
use ham_core::config::Config;
use ham_core::runfilter::{IndexedRead, RunsRead};
use harness_protocol::api::v1::{EventsPage, RunSummary};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::store::event_shard;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tagsfx::*;

fn active(n: usize, extra: Value) -> RunSummary {
    let mut v = serde_json::to_value(s3_only(&id(n), &format!("2026-10-21T07:0{n}:00Z"))).unwrap();
    v["status"] = json!("active");
    v["phase"] = json!("green");
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

/// The buffer of one draw at `w` x `h`.
fn buffer(app: &App, w: u16, h: u16) -> ratatui::buffer::Buffer {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    t.backend().buffer().clone()
}

/// The text of row `y` of `buf`.
fn row_text(buf: &ratatui::buffer::Buffer, y: u16) -> String {
    (0..buf.area.width)
        .map(|x| buf[(x, y)].symbol().to_string())
        .collect()
}

/// The words of the STATUS cell of the row of `run` and the colour of their first character. The cell follows the RUN column: the
/// gutter, a gap, the 28 columns of RUN and a gap, inside the border.
fn status_of(buf: &ratatui::buffer::Buffer, run: &str) -> (String, Color) {
    let y = (0..buf.area.height)
        .find(|&y| row_text(buf, y).contains(run))
        .unwrap_or_else(|| panic!("{run} is not on screen"));
    let x0 = 1 + 1 + 1 + 28 + 1;
    let cell: String = (x0..x0 + 14)
        .map(|x| buf[(x, y)].symbol().to_string())
        .collect();
    (cell.trim_end().to_string(), buf[(x0, y)].fg)
}

const NOTE_W: u16 = 200;

fn note(app: &App) -> String {
    bottom_two(&screen_text(app, NOTE_W, 24)).0
}

// ---- the run the app watched last --------------------------------------------------------------------------------------------------

fn event(run: &str, seq: u64, ts: &str, t: EventType, authority: Authority, v: Value) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: format!("01K6A00000000000000000{seq:04}"),
        run_id: run.into(),
        task_id: None,
        agent_id: (authority == Authority::Agent).then(|| "direct".to_string()),
        seq,
        ts: ts.into(),
        event_type: t,
        authority,
        payload: Payload::Inline { value: v },
    }
}

/// The events of `run` up to its first session's start at 07:05:10 and a copy at 07:05:30.
fn working(run: &str) -> Vec<Envelope> {
    let h = Authority::Harness;
    vec![
        event(
            run,
            1,
            "2026-10-21T07:05:00Z",
            EventType::RunCreated,
            h,
            json!({"target": {"mode": "s3-only"}}),
        ),
        event(
            run,
            2,
            "2026-10-21T07:05:00Z",
            EventType::SessionStarted,
            h,
            json!({"agentId": "direct", "engine": "cline", "modelId": "global.anthropic.claude-sonnet-5-5"}),
        ),
        event(
            run,
            3,
            "2026-10-21T07:05:00Z",
            EventType::GoalStatus,
            h,
            json!({"status": "active", "phase": "green"}),
        ),
        event(
            run,
            4,
            "2026-10-21T07:05:10Z",
            EventType::TurnStarted,
            Authority::Agent,
            json!({"turn": 1, "engine": "cline", "role": "direct", "session": 1, "beatS": 60}),
        ),
        event(
            run,
            5,
            "2026-10-21T07:05:30Z",
            EventType::TurnProgress,
            Authority::Agent,
            json!({"turn": 1, "savedCopy": {"at": "2026-10-21T07:05:30Z", "count": 1, "headSha": "ab".repeat(20), "session": 1}}),
        ),
    ]
}

/// `events` read for the run screen of `run` at the clock `now`.
fn read(app: &mut App, events: Vec<Envelope>) {
    let mut by_shard: std::collections::BTreeMap<u8, Vec<Envelope>> = Default::default();
    for e in events {
        by_shard
            .entry(event_shard(e.authority, e.agent_id.as_deref()))
            .or_default()
            .push(e);
    }
    app.update(Msg::Pages(Ok(by_shard
        .into_iter()
        .map(|(s, events)| {
            let next_after = events.last().map(|e| e.event_id.clone());
            (s, EventsPage { events, next_after })
        })
        .collect())));
}

/// The service's word that the start of session 1 of `run` did not run, at 07:16:10: session 2 starts after a pause of 900 s.
fn paused(run: &str) -> Envelope {
    event(
        run,
        6,
        "2026-10-21T07:16:10Z",
        EventType::RunWaiting,
        Authority::Harness,
        json!({"kind": "session-lost", "session": 1, "decidedAt": "2026-10-21T07:16:10Z", "cause": "no-result", "silenceS": 600,
               "lostInARow": 1, "then": "restart", "nextSession": 2, "from": "start", "pauseS": 900,
               "startFailure": "no EC2 capacity or vCPU limit"}),
    )
}

#[test]
fn d1402fixfixfix_the_watched_run_in_a_pause_reads_as_paused_on_the_run_screen_and_in_its_row() {
    let run = id(5);
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.set_now(unix("2026-10-21T07:16:20Z"));
    let _ = app.open_run(&run);
    let mut events = working(&run);
    events.push(paused(&run));
    read(&mut app, events);
    let screen = screen_text(&app, 160, 40);
    assert!(
        screen.contains("paused before session 2"),
        "TRIGGER PRESENT: the run screen says the pause: {screen}"
    );
    assert!(!screen.contains("waiting for session 2"), "{screen}");
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.screen(), Screen::Runs);
    let rows = vec![
        active(5, json!({"session": 1})),
        active(1, json!({"session": 1})),
    ];
    app.update(Msg::RunsIndexed(Ok(IndexedRead {
        read: RunsRead::All(rows),
        index: vec![entry(&run, Some(&[])), entry(&id(1), Some(&[]))],
    })));
    let buf = buffer(&app, 200, 24);
    assert_eq!(
        status_of(&buf, &run),
        ("session paused".to_string(), Color::Yellow)
    );
    assert_eq!(note(&app), "2 runs \u{b7} paused before session 2");
}

#[test]
fn d1402fixfixfix_a_row_that_carries_the_pause_reads_as_paused_on_the_runs_screen() {
    let app = app_with(
        vec![active(
            3,
            json!({"session": 1, "pause": {"session": 2, "endsAt": "2026-10-21T07:31:10Z"}}),
        )],
        vec![entry(&id(3), Some(&[]))],
    );
    let buf = buffer(&app, 200, 24);
    assert_eq!(
        status_of(&buf, &id(3)),
        ("session paused".to_string(), Color::Yellow)
    );
    assert_eq!(
        note(&app),
        "1 runs \u{b7} paused before session 2 until 07:31 UTC"
    );
}

/// The stand-in stage of `ham runs`: it answers the list route with one page and records the path.
#[derive(Default)]
struct Stage {
    pages: Mutex<VecDeque<Value>>,
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        _method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let (status, body) = match self.pages.lock().unwrap().pop_front() {
            Some(b) => (200, b),
            None => (500, json!({"code": "unscripted", "message": path})),
        };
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
        unreachable!("ham runs fetches nothing")
    }
}

#[tokio::test]
async fn d1402fixfixfix_ham_runs_json_says_the_pause_with_its_code_word() {
    let row = serde_json::to_value(active(
        3,
        json!({"session": 1, "pause": {"session": 2, "endsAt": "2026-10-21T07:31:10Z"}}),
    ))
    .unwrap();
    let stage = Arc::new(Stage::default());
    stage
        .pages
        .lock()
        .unwrap()
        .push_back(json!({"runs": [row]}));
    let api = Api::new(stage.clone()).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    let argv: Vec<String> = ["runs", "--no-runway", "--json"]
        .iter()
        .map(ToString::to_string)
        .collect();
    let invocation = parse(&argv).unwrap();
    let env = |_: &str| None;
    let downloads = std::env::temp_dir();
    let out = run_captured(
        &invocation,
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
    assert_eq!(out.code, 0);
    let v: Value = serde_json::from_str(out.stdout_text().lines().next().unwrap()).unwrap();
    assert_eq!(
        v["runs"][0]["sessionGap"],
        json!({"gap": "paused", "words": "paused before session 2 until 07:31 UTC", "session": 1}),
        "{v}"
    );
    assert_eq!(v["runs"][0]["status"], json!("active"));
}
