//! Issue 1283: the terminal app warns at the first throttled retry, before the retries are spent, on an 80x24 terminal (no title band there).
//!
//! - The run screen: the row under the header (the status line's banner row) says `throttled, N retries on <model>` from the run's own events,
//!   from the first throttled retry of the current session; a retry that is no throttle adds nothing, and a new session starts the count again.
//!   The header row keeps what it showed.
//! - The Runs screen: the title row names the caller's runs a throttled retry holds back, from `GET /v1/limits` (`Msg::Limits`), with the run, its
//!   model and the count, in one row that fits 80 columns; an answer with none, a failed read and a stage before the route (404) show nothing.
//!   The event loop reads the limits beside its reads of the list (at most once per `LIMITS_EVERY_S`), so no key and no tick sends more.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham::tui::{App, DirectSettings, Msg};
use harness_protocol::api::v1::{EventsPage, RunDetail};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::limits::{LimitsResponse, ThrottledRun};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::{Value, json};

const RUN: &str = "01M9HJ4MXA2C2HD88HD7G2MC0K";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const START: &str = "2026-12-11T05:00:00Z";
const THROTTLE: &str = "engine error -32603: ThrottlingException: Too many requests, please wait";

fn screen_at(app: &App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..h {
        let line: String = (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect();
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn first_row(app: &App) -> String {
    screen_at(app, 80, 24).lines().next().unwrap().to_string()
}

fn env(n: u32, t: EventType, agent: Option<&str>, v: Value) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: format!("01M9HJ4MXA2C2HD88HD7G{n:05}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: agent.map(str::to_string),
        seq: u64::from(n),
        ts: START.into(),
        event_type: t,
        authority: if agent.is_some() {
            Authority::Agent
        } else {
            Authority::Harness
        },
        payload: Payload::Inline { value: v },
    }
}

fn pages(events: Vec<Envelope>) -> Msg {
    let mut by_shard: std::collections::BTreeMap<u8, Vec<Envelope>> = Default::default();
    for e in events {
        let s = harness_protocol::store::event_shard(e.authority, e.agent_id.as_deref());
        by_shard.entry(s).or_default().push(e);
    }
    Msg::Pages(Ok(by_shard
        .into_iter()
        .map(|(s, events)| {
            let next_after = events.last().map(|e| e.event_id.clone());
            (s, EventsPage { events, next_after })
        })
        .collect()))
}

fn start() -> Vec<Envelope> {
    vec![
        env(
            1,
            EventType::RunCreated,
            None,
            json!({"target": {"mode": "s3-only"}}),
        ),
        env(
            2,
            EventType::SessionStarted,
            None,
            json!({"agentId": "direct", "engine": "cline", "modelId": OPUS}),
        ),
        env(
            3,
            EventType::GoalStatus,
            None,
            json!({"status": "active", "phase": "green"}),
        ),
        env(
            4,
            EventType::TurnStarted,
            Some("direct"),
            json!({"turn": 1, "engine": "cline", "model": OPUS, "role": "direct", "session": 1}),
        ),
    ]
}

fn retry(n: u32, attempt: u32, detail: &str) -> Envelope {
    env(
        n,
        EventType::TurnProgress,
        Some("direct"),
        json!({"turn": 1, "kind": "provider-retry", "attempt": attempt, "of": 4, "class": "transient", "backoffS": 12, "detail": detail}),
    )
}

fn detail() -> Msg {
    let d: RunDetail = serde_json::from_value(json!({
        "summary": {"runId": RUN, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
                    "createdAt": START, "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b"},
        "objective": "Build a todo API with tests", "tokensUsed": 1000, "costUsd": 0.01
    }))
    .unwrap();
    Msg::Detail(Ok(Box::new(d)))
}

fn on_screen(extra: Vec<Envelope>) -> App {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.set_now(harness_protocol::common::parse_utc_unix(START).unwrap() + 60);
    app.open_run(RUN);
    let mut events = start();
    events.extend(extra);
    app.update(pages(events));
    app.update(detail());
    app
}

/// The rows of the run screen at 80x24 that name a throttle.
fn throttle_rows(app: &App) -> Vec<String> {
    screen_at(app, 80, 24)
        .lines()
        .filter(|l| l.contains("throttled"))
        .map(str::to_string)
        .collect()
}

#[test]
fn i1283_the_status_line_names_the_first_throttled_retry_at_80_columns() {
    let app = on_screen(vec![retry(10, 1, THROTTLE)]);
    let rows = throttle_rows(&app);
    assert_eq!(
        rows.len(),
        1,
        "TRIGGER PRESENT: the first throttled retry is named: {}",
        screen_at(&app, 80, 24)
    );
    assert!(rows[0].chars().count() <= 80, "{}", rows[0]);
    assert!(
        rows[0].contains("throttled, 1 retry on Claude Opus 5.5"),
        "{}",
        rows[0]
    );
    // It is the row under the header: the header keeps its own words (the state and the trouble of issue 1233).
    let lines: Vec<String> = screen_at(&app, 80, 24)
        .lines()
        .map(str::to_string)
        .collect();
    assert!(
        lines[0].contains("active") && !lines[0].contains("throttled"),
        "{}",
        lines[0]
    );
    assert!(
        lines[1].contains("throttled"),
        "the banner row: {}",
        lines[1]
    );
    // A second throttled retry counts.
    let app = on_screen(vec![retry(10, 1, THROTTLE), retry(11, 2, THROTTLE)]);
    assert!(
        throttle_rows(&app)[0].contains("throttled, 2 retries"),
        "{:?}",
        throttle_rows(&app)
    );
}

#[test]
fn i1283_a_retry_that_is_no_throttle_and_a_new_session_name_no_throttle() {
    let app = on_screen(vec![retry(
        10,
        1,
        "Internal error: The operation timed out.",
    )]);
    assert!(
        throttle_rows(&app).is_empty(),
        "{}",
        screen_at(&app, 80, 24)
    );
    let fresh = env(
        11,
        EventType::TurnProgress,
        Some("direct"),
        json!({"turn": 1, "kind": "new-session", "session": 2, "text": "fresh session 2"}),
    );
    let app = on_screen(vec![retry(10, 1, THROTTLE), fresh]);
    assert!(
        throttle_rows(&app).is_empty(),
        "a new session starts the count again: {}",
        screen_at(&app, 80, 24)
    );
}

fn throttled(n: u32) -> LimitsResponse {
    LimitsResponse {
        updating: false,
        limits: vec![],
        throttled: vec![ThrottledRun {
            run_id: RUN.into(),
            model: Some(OPUS.into()),
            retries: n,
            session: Some(1),
            last_at: START.into(),
        }],
        partial: false,
    }
}

#[test]
fn i1283_the_runs_screen_names_a_run_a_throttled_retry_holds_back_in_its_title_row() {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.update(Msg::Runs(Ok(vec![])));
    assert!(
        !first_row(&app).contains("throttled"),
        "{}",
        first_row(&app)
    );
    app.update(Msg::Limits(Ok(throttled(2))));
    let row = first_row(&app);
    assert!(row.chars().count() <= 80, "{row}");
    for word in ["throttled", &RUN[..8], "2 retries"] {
        assert!(
            row.contains(word),
            "TRIGGER PRESENT: the title row names {word}: {row}"
        );
    }
    // A wider terminal has room for the model's whole name: the run, its model and the count.
    let wide = screen_at(&app, 120, 24);
    let row = wide.lines().next().unwrap();
    assert!(row.contains("on Claude Opus 5.5, 2 retries"), "{row}");
    // An answer with no throttled run takes it away; a failed read keeps nothing stale either.
    app.update(Msg::Limits(Ok(LimitsResponse::default())));
    assert!(
        !first_row(&app).contains("throttled"),
        "{}",
        first_row(&app)
    );
    app.update(Msg::Limits(Ok(throttled(1))));
    app.update(Msg::Limits(Err("no such route".into())));
    assert!(
        !first_row(&app).contains("throttled"),
        "{}",
        first_row(&app)
    );
}

/// Issue 1283: the terminal app shows only the throttled runs, so its read of the limits asks for them alone
/// (`GET /v1/limits?only=throttled`): the stage reads no account quota and no metric for it.
#[tokio::test]
async fn dnew_r48fix_the_app_reads_the_throttled_runs_alone() {
    let fake = support::Fake::start().await;
    *fake.faults.limits_answer.lock().unwrap() =
        Some(serde_json::to_string(&throttled(1)).unwrap());
    let api = ham::api::Api::new(std::sync::Arc::new(
        ham::https::HttpsPlane::new(
            &fake.endpoint,
            ham::sigv4::Signer::new(support::REGION, support::creds()),
        )
        .unwrap(),
    ));
    let msg = ham::tui::perform(
        &api,
        std::path::Path::new("."),
        ham::tui::Effect::ReadLimits,
    )
    .await;
    assert!(matches!(msg, Some(Msg::Limits(Ok(_)))), "{msg:?}");
    let reads: Vec<_> = fake
        .mem
        .seen()
        .into_iter()
        .filter(|s| s.method == "GET" && s.path.ends_with("/v1/limits"))
        .collect();
    assert_eq!(reads.len(), 1, "TRIGGER PRESENT: one read of the limits");
    assert_eq!(reads[0].query, "only=throttled", "{:?}", reads[0].path);
}
