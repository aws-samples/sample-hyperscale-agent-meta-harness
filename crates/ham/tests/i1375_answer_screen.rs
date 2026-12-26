//! Issue 1375, point 4: the terminal app reads the state of an answer from the run's own events and says it in the words of the commands: an
//! accepted answer waits for the session to take it, the session took it, or it reached no session.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::tui::{App, DirectSettings, Effect, Msg};
use harness_protocol::api::v1::{EventsPage, InputAccepted, RunSummary};
use harness_protocol::common::parse_utc_unix;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";
const WAITING: &str = "waiting for the session to take it";

fn id(n: u32) -> String {
    format!("01M5A2R7K3C9XJ4D8E6F{n:06}")
}

fn event(n: u32, t: EventType, authority: Authority, value: Value) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: id(n),
        run_id: RUN.into(),
        task_id: None,
        agent_id: (authority == Authority::Agent).then(|| "direct".to_string()),
        seq: u64::from(n),
        ts: "2026-10-15T13:41:07Z".into(),
        event_type: t,
        authority,
        payload: Payload::Inline { value },
    }
}

fn harness(n: u32, t: EventType, v: Value) -> Envelope {
    event(n, t, Authority::Harness, v)
}

/// A working run whose session asked question 10.
fn asked() -> Vec<Envelope> {
    vec![
        harness(
            1,
            EventType::SessionStarted,
            json!({"agentId": "direct", "engine": "cline", "modelId": "us.anthropic.claude-opus-5-5"}),
        ),
        harness(
            2,
            EventType::GoalStatus,
            json!({"status": "active", "phase": "green"}),
        ),
        event(
            10,
            EventType::TurnProgress,
            Authority::Agent,
            json!({"turn": 1, "kind": "needs-input", "requestId": id(10), "n": 1, "reason": "engine_stop",
                   "title": "Cline stopped its own prompt", "blocking": true, "options": ["continue_with_prompt", "finish"],
                   "canContinue": true, "waitS": 1800, "expiresAt": "2026-10-15T14:11:07Z", "reportsTaken": true}),
        ),
    ]
}

fn accepted() -> Envelope {
    harness(
        11,
        EventType::RunWaiting,
        json!({"kind": "answer-accepted", "requestId": id(10), "action": "continue_with_prompt", "acceptedAt": "2026-10-15T13:42:00Z"}),
    )
}

fn taken() -> Envelope {
    event(
        12,
        EventType::TurnProgress,
        Authority::Agent,
        json!({"turn": 1, "answerTaken": {"requestId": id(10), "action": "continue_with_prompt", "takenAt": "2026-10-15T13:42:02Z"}}),
    )
}

pub(crate) fn pages(events: Vec<Envelope>) -> Msg {
    let mut by_shard: BTreeMap<u8, Vec<Envelope>> = BTreeMap::new();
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

pub(crate) fn screen(app: &App) -> String {
    let mut t = Terminal::new(TestBackend::new(160, 40)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let b = t.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..b.area.height {
        for x in 0..b.area.width {
            out.push_str(b[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn opened() -> App {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.set_now(parse_utc_unix("2026-10-15T13:44:07Z").unwrap());
    app.open_run(RUN);
    app.update(pages(asked()));
    app
}

#[test]
fn i1375_the_run_screen_says_where_an_accepted_answer_is() {
    let mut app = opened();
    assert!(screen(&app).contains("Cline needs you"), "{}", screen(&app));
    app.update(pages(vec![accepted()]));
    let s = screen(&app);
    assert!(s.contains(WAITING), "{s}");
    assert!(
        !s.contains("Cline needs you"),
        "the question waits for nobody: {s}"
    );
    // The answer keys say the same instead of asking again.
    app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
    assert!(screen(&app).contains(WAITING), "{}", screen(&app));
    app.update(pages(vec![taken()]));
    let s = screen(&app);
    assert!(s.contains("the session took it"), "{s}");
    assert!(!s.contains(WAITING), "{s}");
}

#[test]
fn i1375_the_run_screen_says_that_an_answer_reached_no_session() {
    let mut app = opened();
    app.update(pages(vec![
        accepted(),
        harness(
            20,
            EventType::GoalBlocked,
            json!({"reason": "no session answered"}),
        ),
        harness(
            21,
            EventType::GoalStatus,
            json!({"status": "blocked", "phase": "delivering"}),
        ),
        harness(22, EventType::RunCompleted, json!({"status": "blocked"})),
    ]));
    let s = screen(&app);
    assert!(s.contains("your answer reached no session"), "{s}");
}

#[test]
fn i1375_the_runs_screen_says_it_for_the_selected_run() {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    let row: RunSummary = serde_json::from_value(json!({
        "runId": RUN, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-10-15T13:00:00Z", "ownerPrincipalArn": "arn:aws:sts::111122223333:assumed-role/Admin/x",
        "answeredInput": {"requestId": id(10), "action": "continue_with_prompt", "acceptedAt": "2026-10-15T13:42:00Z", "state": "waiting"}
    }))
    .unwrap();
    app.update(Msg::Runs(Ok(vec![row])));
    let s = screen(&app);
    assert!(s.contains(WAITING), "{s}");
    assert!(!s.contains("needs input"), "{s}");
}

fn answers(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|e| matches!(e, Effect::Answer { .. }))
        .count()
}

/// One tick of an app whose reads of the run succeed and find nothing new.
fn tick(app: &mut App) -> Vec<Effect> {
    let effects = app.tick();
    if effects.iter().any(|e| matches!(e, Effect::Poll { .. })) {
        app.update(pages(vec![]));
    }
    effects
}

/// An answer the service handed out and no session has is sent once more, as `ham say` sends it: the keys no longer answer the question.
/// One the session took is not.
#[test]
fn i1375_the_app_sends_a_waiting_answer_once_more() {
    for took in [false, true] {
        let mut app = opened();
        let f = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE);
        app.handle_key(f);
        assert_eq!(answers(&app.handle_key(f)), 1);
        app.update(answered());
        app.update(pages(vec![accepted()]));
        if took {
            app.update(pages(vec![taken()]));
        }
        let mut sent = 0;
        for _ in 0..400 {
            sent += answers(&tick(&mut app));
        }
        assert_eq!(sent, usize::from(!took), "took {took}");
    }
}

/// While the repeat is on its way no other answer goes out, so the reply to it is never taken for the reply to another answer.
#[test]
fn i1375_no_other_answer_goes_out_while_the_repeat_is_on_its_way() {
    let mut app = opened();
    let f = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE);
    app.handle_key(f);
    app.handle_key(f);
    app.update(answered());
    app.update(pages(vec![accepted()]));
    let repeated = (0..400).any(|_| answers(&tick(&mut app)) == 1);
    assert!(repeated, "TRIGGER ABSENT: the app sent no repeat");
    // The session asks a second question before the repeat is answered.
    let mut second = asked().remove(2);
    second.event_id = id(30);
    if let Payload::Inline { value } = &mut second.payload {
        value["requestId"] = json!(id(30));
    }
    app.update(pages(vec![second]));
    app.handle_key(f);
    assert_eq!(answers(&app.handle_key(f)), 0);
    app.update(answered());
    app.handle_key(f);
    assert_eq!(answers(&app.handle_key(f)), 1);
}

/// The question closed at the time limit while its answer waited: the app says that the answer was not used, in the words of the commands.
#[test]
fn i1375_the_run_screen_says_that_a_closed_question_did_not_use_the_answer() {
    let mut app = opened();
    app.update(pages(vec![accepted()]));
    app.update(pages(vec![event(
        12,
        EventType::TurnProgress,
        Authority::Agent,
        json!({"turn": 1, "kind": "input-closed", "requestId": id(10), "how": "deadline", "waitedS": 60}),
    )]));
    let s = screen(&app);
    assert!(
        s.contains("closed at the run's time limit; your answer was not used"),
        "{s}"
    );
}

/// The app after `f f` was sent to question 10 and accepted; the run's events show that no session has taken it.
fn waiting() -> App {
    let mut app = opened();
    let f = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE);
    app.handle_key(f);
    assert_eq!(answers(&app.handle_key(f)), 1);
    app.update(answered());
    app.update(pages(vec![finish_accepted()]));
    app
}

fn finish_accepted() -> Envelope {
    harness(
        11,
        EventType::RunWaiting,
        json!({"kind": "answer-accepted", "requestId": id(10), "action": "finish", "acceptedAt": "2026-10-15T13:42:00Z"}),
    )
}

fn answered() -> Msg {
    reply(Ok(InputAccepted {
        run_id: RUN.into(),
        request_id: id(10),
        state: "already-queued".into(),
    }))
}

/// The service's reply to the answer to question 10.
fn reply(result: Result<InputAccepted, String>) -> Msg {
    Msg::Answered {
        run_id: RUN.into(),
        request_id: id(10),
        result,
    }
}

fn press(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
}

/// Leaves the run's screen for the Runs list, and from there for the Settings when `settings` holds.
fn leave(app: &mut App, settings: bool) {
    press(app, KeyCode::Esc);
    if settings {
        press(app, KeyCode::Char('s'));
    }
    let s = screen(app);
    let there = if settings {
        "ham · Settings"
    } else {
        "ham · Runs"
    };
    assert!(s.contains(there), "TRIGGER ABSENT: {there}: {s}");
}

/// The repeats go on from the Runs list and from the Settings, each after a read of the run that shows the answer still waiting.
#[test]
fn i1375_a_waiting_answer_is_repeated_from_every_screen() {
    for settings in [false, true] {
        let mut app = waiting();
        leave(&mut app, settings);
        let (mut sent, mut read) = (0, false);
        for second in 0..60 {
            let effects = app.tick();
            if answers(&effects) == 1 {
                assert!(
                    read,
                    "settings {settings}, {second} s: sent from a stale view"
                );
                sent += 1;
                read = false;
                app.update(answered());
            }
            if effects.iter().any(|e| matches!(e, Effect::Poll { .. })) {
                read = true;
                app.update(pages(vec![]));
            }
        }
        assert!(
            (2..=4).contains(&sent),
            "settings {settings}: {sent} repeats in 60 s"
        );
    }
}

/// On another screen the app asks for a read before a repeat: an answer the session took meanwhile is not sent again, and then nothing is
/// read any more.
#[test]
fn i1375_no_repeat_goes_out_from_a_stale_view() {
    for settings in [true, false] {
        let mut app = waiting();
        leave(&mut app, settings);
        let (mut sent, mut reads) = (0, 0);
        for _ in 0..200 {
            let effects = app.tick();
            sent += answers(&effects);
            if effects.iter().any(|e| matches!(e, Effect::Poll { .. })) {
                reads += 1;
                app.update(pages(vec![taken()]));
            }
        }
        assert_eq!(
            sent, 0,
            "settings {settings}: repeated an answer the session has"
        );
        assert_eq!(reads, 1, "settings {settings}: one look before the repeat");
    }
}

/// A repeat, or a read, that the sign-in fails says nothing about the answer: the repeats go on when a request works again. Any other
/// refusal ends them, which pins what stays.
#[test]
fn i1375_the_repeats_go_on_after_a_new_sign_in() {
    for (refusal, goes_on) in [
        ("HTTP 401: Unauthorized (unauthorized)", true),
        (
            "HTTP 403: The security token included in the request is expired (forbidden)",
            true,
        ),
        (
            "HTTP 409: this question was already answered with finish (already-answered)",
            false,
        ),
        (
            "HTTP 410: the answer window closed (request-expired)",
            false,
        ),
    ] {
        let mut app = waiting();
        assert!(
            (0..60).any(|_| answers(&tick(&mut app)) == 1),
            "TRIGGER ABSENT: no repeat"
        );
        app.update(reply(Err(refusal.into())));
        // The sign-in is gone for a while: no read works, and nothing is sent from what was read before.
        for _ in 0..60 {
            let effects = app.tick();
            assert_eq!(answers(&effects), 0, "{refusal}: sent while no read works");
            if effects.iter().any(|e| matches!(e, Effect::Poll { .. })) {
                app.update(Msg::Pages(Err("HTTP 403: expired (forbidden)".into())));
            }
        }
        let again = (0..60).any(|_| answers(&tick(&mut app)) == 1);
        assert_eq!(again, goes_on, "{refusal}");
    }
}

/// The one repeat for a worker that does not report the taking failed at the sign-in: it goes out when a request works again, and once.
#[test]
fn i1375_the_one_repeat_for_an_older_worker_survives_the_sign_in() {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.open_run(RUN);
    let mut events = asked();
    if let Payload::Inline { value } = &mut events[2].payload {
        value.as_object_mut().unwrap().remove("reportsTaken");
    }
    app.update(pages(events));
    press(&mut app, KeyCode::Char('f'));
    press(&mut app, KeyCode::Char('f'));
    app.update(answered());
    app.update(pages(vec![finish_accepted()]));
    let repeats = |app: &mut App| (0..60).filter(|_| answers(&tick(app)) == 1).count();
    assert_eq!(repeats(&mut app), 1, "TRIGGER ABSENT: no repeat");
    app.update(reply(Err(
        "HTTP 403: The security token included in the request is expired (forbidden)".into(),
    )));
    assert_eq!(repeats(&mut app), 1, "the repeat never arrived");
    app.update(answered());
    assert_eq!(repeats(&mut app), 0, "one repeat is enough");
}

/// The laptop slept: the app's clock counts ticks and stood still, and the view is as old as the sleep. The first tick reads the run and sends
/// nothing. This pins what the wall clock adds.
#[test]
fn i1375_no_repeat_goes_out_right_after_a_sleep() {
    let mut app = waiting();
    for _ in 0..14 {
        tick(&mut app);
    }
    app.set_now(parse_utc_unix("2026-10-15T23:44:07Z").unwrap());
    let mut reads = 0;
    for _ in 0..3 {
        let effects = app.tick();
        assert_eq!(
            answers(&effects),
            0,
            "sent from the view of before the sleep"
        );
        reads += usize::from(effects.iter().any(|e| matches!(e, Effect::Poll { .. })));
    }
    assert_eq!(reads, 1, "one read is on its way");
    app.update(pages(vec![]));
    assert_eq!(answers(&app.tick()), 1, "the answer still waits");
}

/// The person looks at another run and comes back: the answer is still this app's to repeat, and nothing of it goes to the other run.
#[test]
fn i1375_a_waiting_answer_is_repeated_after_a_look_at_another_run() {
    let mut app = waiting();
    app.open_run("01M4ZHFBV5SDX7J92E6YRH4QTX");
    assert!(
        (0..40).all(|_| answers(&tick(&mut app)) == 0),
        "sent to another run"
    );
    app.open_run(RUN);
    let mut events = asked();
    events.push(finish_accepted());
    app.update(pages(events));
    let mut sent = Vec::new();
    for _ in 0..40 {
        sent.extend(
            tick(&mut app)
                .into_iter()
                .filter(|e| matches!(e, Effect::Answer { .. })),
        );
    }
    let Some(Effect::Answer { run_id, answer }) = sent.first() else {
        panic!("the answer is never sent again");
    };
    assert_eq!((run_id.as_str(), &answer.request_id), (RUN, &id(10)));
}

/// While no read works on a screen that does not refresh the run, the app looks again every few seconds and not at every tick.
#[test]
fn i1375_a_repeat_that_cannot_read_the_run_waits_between_its_reads() {
    for settings in [false, true] {
        let mut app = waiting();
        leave(&mut app, settings);
        let mut reads = 0;
        for _ in 0..75 {
            if app.tick().iter().any(|e| matches!(e, Effect::Poll { .. })) {
                reads += 1;
                app.update(Msg::Pages(Err("HTTP 403: expired (forbidden)".into())));
            }
        }
        assert!(
            (8..=13).contains(&reads),
            "settings {settings}: {reads} reads in the minute after the first"
        );
    }
}

const OTHER: &str = "01M4ZHFBV5SDX7J92E6YRH4QTX";

/// The events of [`asked`] for the other run, with question 50.
fn other_asked() -> Vec<Envelope> {
    let mut events = asked();
    for e in &mut events {
        e.run_id = OTHER.into();
    }
    events[2].event_id = id(50);
    if let Payload::Inline { value } = &mut events[2].payload {
        value["requestId"] = json!(id(50));
    }
    events
}

/// `f f`: the finish that goes out.
fn finish(app: &mut App) -> usize {
    let f = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE);
    app.handle_key(f);
    answers(&app.handle_key(f))
}

/// A refusal of the answer to one run arrives while another run is on screen: it is no notice of that run, and the answer that run has on
/// its way stays this app's to repeat.
#[test]
fn i1375_a_refusal_of_one_run_touches_no_answer_of_another() {
    let mut app = opened();
    assert_eq!(finish(&mut app), 1);
    app.open_run(OTHER);
    app.update(pages(other_asked()));
    assert_eq!(finish(&mut app), 1, "TRIGGER ABSENT");
    let why = "HTTP 409: this question was already answered with finish (already-answered)";
    app.update(reply(Err(why.into())));
    assert!(
        !screen(&app).contains("already answered"),
        "{}",
        screen(&app)
    );
    assert_eq!(
        finish(&mut app),
        0,
        "the answer of this run is still on its way"
    );
    let sent = InputAccepted {
        run_id: OTHER.into(),
        request_id: id(50),
        state: "queued".into(),
    };
    app.update(Msg::Answered {
        run_id: OTHER.into(),
        request_id: id(50),
        result: Ok(sent),
    });
    let mut word = finish_accepted();
    word.run_id = OTHER.into();
    word.event_id = id(51);
    if let Payload::Inline { value } = &mut word.payload {
        value["requestId"] = json!(id(50));
    }
    app.update(pages(vec![word]));
    let mut sent = (0..40).flat_map(|_| tick(&mut app));
    let repeat = sent.find(|e| matches!(e, Effect::Answer { .. }));
    let Some(Effect::Answer { run_id, answer }) = repeat else {
        panic!("the answer of the run on screen is never sent again");
    };
    assert_eq!((run_id.as_str(), &answer.request_id), (OTHER, &id(50)));
}

/// The first send is still on its way when the person comes back to its run: no second answer goes out beside it.
#[test]
fn i1375_an_answer_on_its_way_stays_the_one_after_a_look_at_another_run() {
    let mut app = opened();
    assert_eq!(finish(&mut app), 1);
    app.open_run(OTHER);
    app.open_run(RUN);
    app.update(pages(asked()));
    assert_eq!(
        finish(&mut app),
        0,
        "a second answer while the first is on its way"
    );
    // Its reply gives the keys back when the service refused it.
    app.update(reply(Err("HTTP 503: retry (unavailable)".into())));
    assert_eq!(finish(&mut app), 1);
}

/// The same run is opened at another place, as a hit of the chat search does: its waiting answer is repeated as before.
#[test]
fn i1375_a_waiting_answer_is_repeated_after_the_run_is_opened_at_a_search_hit() {
    use ham::tui::ext::Done;
    use std::time::{Duration, Instant};
    let mut app = waiting();
    let mut at = Instant::now();
    let mut key = |app: &mut App, code, with| {
        at += Duration::from_millis(300);
        app.handle_key_at(KeyEvent::new(code, with), at)
    };
    key(&mut app, KeyCode::Char('o'), KeyModifiers::CONTROL);
    for c in "percent".chars() {
        key(&mut app, KeyCode::Char(c), KeyModifiers::NONE);
    }
    let hits = json!({"hits": [{"runId": RUN, "createdAt": "2026-10-15T13:00:00Z", "field": "chat", "snippet": "the percent helper",
        "seq": 3, "offset": 5, "open": "open-token-7", "coverage": "full"}], "searched": 3, "partial": false, "more": false, "partialCoverage": 0});
    app.update(Msg::Ext(Done::Searched {
        query: "percent".into(),
        result: Ok(serde_json::from_value(hits).unwrap()),
    }));
    let effects = key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        app.focused_run() == Some(RUN) && effects.iter().any(|e| matches!(e, Effect::Poll { .. })),
        "TRIGGER ABSENT: {effects:?}"
    );
    let mut events = asked();
    events.push(finish_accepted());
    app.update(pages(events));
    let sent: usize = (0..40).map(|_| answers(&tick(&mut app))).sum();
    assert!(sent > 0, "the answer is never sent again");
}

/// The reply to the answer of an earlier question comes after the session asked a newer one and the service took its answer: the newer answer
/// stays the one to repeat.
#[test]
fn i1375_a_late_reply_to_an_earlier_question_ends_no_repeats() {
    let mut app = opened();
    assert_eq!(finish(&mut app), 1);
    let mut second = asked().remove(2);
    second.event_id = id(30);
    if let Payload::Inline { value } = &mut second.payload {
        value["requestId"] = json!(id(30));
    }
    app.update(pages(vec![second]));
    assert_eq!(finish(&mut app), 1, "TRIGGER ABSENT: the newer question");
    let queued = |request: &str| Msg::Answered {
        run_id: RUN.into(),
        request_id: request.into(),
        result: Ok(InputAccepted {
            run_id: RUN.into(),
            request_id: request.into(),
            state: "queued".into(),
        }),
    };
    app.update(queued(&id(30)));
    app.update(queued(&id(10)));
    let mut word = finish_accepted();
    word.event_id = id(31);
    if let Payload::Inline { value } = &mut word.payload {
        value["requestId"] = json!(id(30));
    }
    app.update(pages(vec![word]));
    let mut sent = (0..40).flat_map(|_| tick(&mut app));
    let Some(Effect::Answer { answer, .. }) = sent.find(|e| matches!(e, Effect::Answer { .. }))
    else {
        panic!("the newer answer is never sent again");
    };
    assert_eq!(answer.request_id, id(30));
}
