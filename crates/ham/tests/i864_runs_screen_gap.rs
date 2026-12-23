//! Issue 864, point 2, on the Runs screen: the STATUS cell of a run that goes on without a session that answers says so in the colour
//! the screen gives a run to look at (yellow), in place of the plain `active` of a healthy run. The words come from the row's facts (a
//! recorded cancel, a session the service finds silent) and, for the run the app watched last, from that run's view while its last
//! read is fresh (the session the service starts after a lost one). The note under the table gives the full words of the selected run.
//! A run whose session answers, and a run that has ended, keep the cell they had.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::tagsfx;

use crossterm::event::KeyCode;
use ham::tui::{App, DirectSettings, Msg, Screen};
use ham_core::runfilter::{IndexedRead, RunsRead};
use harness_protocol::api::v1::{EventsPage, RunSummary};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::store::event_shard;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use serde_json::{Value, json};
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

#[test]
fn i864_the_status_cell_says_the_gap_from_the_rows_facts_in_the_warning_colour() {
    let app = app_with(
        vec![
            active(
                3,
                json!({"session": 2, "sessionSilentSince": "2026-10-21T07:05:22Z"}),
            ),
            active(
                2,
                json!({"session": 1, "cancelRequestedAt": "2026-10-21T07:06:40Z"}),
            ),
            active(1, json!({"session": 1})),
        ],
        vec![
            entry(&id(3), Some(&[])),
            entry(&id(2), Some(&[])),
            entry(&id(1), Some(&[])),
        ],
    );
    let buf = buffer(&app, 200, 24);
    assert_eq!(
        status_of(&buf, &id(3)),
        ("session silent".to_string(), Color::Yellow)
    );
    assert_eq!(
        status_of(&buf, &id(2)),
        ("cancelling".to_string(), Color::Yellow)
    );
    // Guard: a run whose session answers keeps the plain `active`.
    assert_eq!(
        status_of(&buf, &id(1)),
        ("active".to_string(), Color::Reset)
    );
    // The note keeps the full words of the selected run.
    assert_eq!(note(&app), "3 runs \u{b7} session silent since 07:05 UTC");
}

/// Guard, green on the base too: a run that ended keeps its status word, whatever its row carries.
#[test]
fn i864_an_ended_run_keeps_its_status_cell() {
    let mut ended = serde_json::to_value(active(
        1,
        json!({"sessionSilentSince": "2026-10-21T07:05:22Z"}),
    ))
    .unwrap();
    ended["status"] = json!("complete");
    ended["phase"] = json!("delivering");
    let app = app_with(
        vec![serde_json::from_value(ended).unwrap()],
        vec![entry(&id(1), Some(&[]))],
    );
    let buf = buffer(&app, 200, 24);
    assert_eq!(
        status_of(&buf, &id(1)),
        ("complete".to_string(), Color::Reset)
    );
    assert_eq!(note(&app), "1 runs");
}

// ---- the run the app watched last --------------------------------------------------------------------------------------------------

const STOP: &str = "The session was asked to end, and a copy of the work could not be saved.";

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

/// The service's word that session 1 of `run` was lost at 07:16:10 and session 2 starts from the copy of 07:05:30.
fn lost(run: &str) -> Envelope {
    event(
        run,
        6,
        "2026-10-21T07:16:10Z",
        EventType::RunWaiting,
        Authority::Harness,
        json!({"kind": "session-lost", "session": 1, "decidedAt": "2026-10-21T07:16:10Z", "lastHeartbeatAt": "2026-10-21T07:06:10Z",
               "cause": "no-heartbeat", "silenceS": 600, "lostInARow": 1, "limit": 3, "then": "restart", "nextSession": 2,
               "from": "copy", "savedAt": "2026-10-21T07:05:30Z"}),
    )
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

#[test]
fn i864_the_row_of_the_watched_run_says_the_session_the_service_starts() {
    let run = id(5);
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.set_now(unix("2026-10-21T07:16:20Z"));
    let _ = app.open_run(&run);
    let mut events = working(&run);
    events.push(lost(&run));
    read(&mut app, events);
    assert!(
        screen_text(&app, 160, 40).contains("waiting for session 2"),
        "TRIGGER PRESENT: the run screen says it"
    );
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.screen(), Screen::Runs);
    // The list knows session 2 and nothing more: the service calls no session silent before its first heartbeat.
    let rows = vec![
        active(5, json!({"session": 2})),
        active(1, json!({"session": 1})),
    ];
    app.update(Msg::RunsIndexed(Ok(IndexedRead {
        read: RunsRead::All(rows.clone()),
        index: vec![entry(&run, Some(&[])), entry(&id(1), Some(&[]))],
    })));
    let buf = buffer(&app, 200, 24);
    assert_eq!(
        status_of(&buf, &run),
        ("session lost".to_string(), Color::Yellow)
    );
    assert_eq!(
        status_of(&buf, &id(1)),
        ("active".to_string(), Color::Reset)
    );
    assert_eq!(note(&app), "2 runs \u{b7} waiting for session 2");
    // Once the read is as old as a silence, the view says nothing about now: the row keeps the service's word alone.
    app.set_now(unix("2026-10-21T07:18:50Z"));
    let buf = buffer(&app, 200, 24);
    assert_eq!(status_of(&buf, &run), ("active".to_string(), Color::Reset));
    assert_eq!(note(&app), "2 runs");
}

#[test]
fn i864_the_row_of_the_watched_run_says_that_a_copy_is_late_while_the_read_is_fresh() {
    // Issue 864, points 2 and 3: the list holds no copy state, so for the run the app watched last the Runs screen reads it from that run's
    // view, under the freshness rule of `SessionGap::listed`: the STATUS cell says `copy late` in the warning colour and the note gives the
    // words of the run screen, with the time of the last stored copy.
    let run = id(7);
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.set_now(unix("2026-10-21T07:06:20Z"));
    let _ = app.open_run(&run);
    let mut events = working(&run);
    events.push(event(
        &run,
        6,
        "2026-10-21T07:06:10Z",
        EventType::TurnProgress,
        Authority::Agent,
        json!({"turn": 1, "kind": "notify", "reason": "copy_not_saved", "outageMinutes": null,
               "detail": "A copy of the work is taking long: storing it has not ended. ham keeps trying."}),
    ));
    read(&mut app, events);
    assert!(
        screen_text(&app, 160, 40).contains("copy late, last saved 07:05 UTC"),
        "TRIGGER PRESENT: the run screen says it"
    );
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.screen(), Screen::Runs);
    let rows = vec![
        active(7, json!({"session": 1})),
        active(1, json!({"session": 1})),
    ];
    app.update(Msg::RunsIndexed(Ok(IndexedRead {
        read: RunsRead::All(rows),
        index: vec![entry(&run, Some(&[])), entry(&id(1), Some(&[]))],
    })));
    let buf = buffer(&app, 200, 24);
    assert_eq!(
        status_of(&buf, &run),
        ("copy late".to_string(), Color::Yellow)
    );
    assert_eq!(
        status_of(&buf, &id(1)),
        ("active".to_string(), Color::Reset)
    );
    assert_eq!(note(&app), "2 runs \u{b7} copy late, last saved 07:05 UTC");
    // Once the read is as old as a silence, the view says nothing about now: the row keeps its plain status.
    app.set_now(unix("2026-10-21T07:08:50Z"));
    let buf = buffer(&app, 200, 24);
    assert_eq!(status_of(&buf, &run), ("active".to_string(), Color::Reset));
    assert_eq!(note(&app), "2 runs");
}

#[test]
fn i864_the_run_screen_says_what_the_service_does_after_a_request_to_end() {
    let run = id(6);
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.set_now(unix("2026-10-21T07:06:20Z"));
    let _ = app.open_run(&run);
    let mut events = working(&run);
    events.push(event(
        &run,
        6,
        "2026-10-21T07:06:10Z",
        EventType::TurnProgress,
        Authority::Agent,
        json!({"turn": 1, "kind": "notify", "reason": "copy_not_saved", "outageMinutes": null, "detail": STOP}),
    ));
    read(&mut app, events);
    let text = screen_text(&app, 160, 50)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        text.contains("session asked to end"),
        "TRIGGER PRESENT: {text}"
    );
    assert!(
        text.contains(
            "The service calls the session lost at the latest when it has received no heartbeat from it for 600 seconds, and then \
             starts a new session when the run has time left."
        ),
        "{text}"
    );
}
