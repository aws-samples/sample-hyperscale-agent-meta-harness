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

// ---- issue 1519: the row and the text of an answer typed in the message box -----------------------------------------------------------------

/// Types `text` in the message box and sends it `after_s` seconds from now: the answer to the open question.
fn type_answer(app: &mut App, text: &str, after_s: u64) {
    press(app, KeyCode::Char('i'));
    for c in text.chars() {
        press(app, KeyCode::Char(c));
    }
    // The app takes no Enter in the first moment after the question came.
    let later = std::time::Instant::now() + std::time::Duration::from_secs(after_s);
    let sent = app.handle_key_at(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), later);
    assert_eq!(answers(&sent), 1, "TRIGGER ABSENT: {}", screen(app));
    press(app, KeyCode::Esc);
}

/// The service's reply to the answer to question `n`.
fn reply_to(n: u32, refusal: Option<&str>) -> Msg {
    Msg::Answered {
        run_id: RUN.into(),
        request_id: id(n),
        result: refusal.map_or_else(
            || {
                Ok(InputAccepted {
                    run_id: RUN.into(),
                    request_id: id(n),
                    state: "queued".into(),
                })
            },
            |why| Err(why.to_string()),
        ),
    }
}

/// The question of [`asked`] with the number 30.
fn newer_question() -> Envelope {
    let mut second = asked().remove(2);
    second.event_id = id(30);
    if let Payload::Inline { value } = &mut second.payload {
        value["requestId"] = json!(id(30));
    }
    second
}

/// Question 10 is answered in the box, the session asks question 30 before the service has replied, and that one is answered too.
fn two_on_their_way() -> App {
    let mut app = opened();
    type_answer(&mut app, "the first answer", 5);
    app.update(pages(vec![newer_question()]));
    type_answer(&mut app, "the second answer", 10);
    app
}

/// Whether a row of the message box says that this answer is on its way to the service. The service has the one of a row that says what the
/// answer waits for.
fn on_its_way(app: &App, text: &str) -> bool {
    let row = format!("{text} \u{2014} sending");
    screen(app)
        .lines()
        .any(|l| l.contains(&row) && !l.contains(&format!("{row}:")))
}

const REFUSED: &str = "HTTP 410: this question was replaced by a newer question; this answer was not sent (request-expired)";

/// The reply to the older question settles the row of the older answer, whichever reply comes first.
#[test]
fn i1519_each_reply_settles_the_row_of_its_own_question() {
    for order in [[10, 30], [30, 10]] {
        let mut app = two_on_their_way();
        let text = |n: u32| {
            if n == 10 {
                "the first answer"
            } else {
                "the second answer"
            }
        };
        assert!(order.iter().all(|n| on_its_way(&app, text(*n))));
        app.update(reply_to(order[0], None));
        assert!(!on_its_way(&app, text(order[0])), "{}", screen(&app));
        assert!(on_its_way(&app, text(order[1])), "{}", screen(&app));
        app.update(reply_to(order[1], None));
        assert!(!on_its_way(&app, text(order[1])), "{}", screen(&app));
    }
}

/// The refusal of the older answer gives its own text back, says why, and leaves the newer answer on its way.
#[test]
fn i1519_a_late_refusal_gives_back_the_text_of_its_own_answer() {
    let mut app = two_on_their_way();
    app.update(reply_to(10, Some(REFUSED)));
    assert_eq!(app.chat_text().as_deref(), Some("the first answer"));
    let s = screen(&app);
    assert!(s.contains("replaced by a newer question"), "{s}");
    assert!(on_its_way(&app, "the second answer"));
    app.update(reply_to(30, None));
    assert!(!on_its_way(&app, "the second answer"));
    assert_eq!(app.chat_text().as_deref(), Some("the first answer"));
}

/// The refusal comes while another run is on the screen: the text is in the box of its own run when the person comes back, and in no other.
#[test]
fn i1519_a_refusal_away_from_the_run_gives_the_typed_text_back() {
    for typed_in_the_box in [true, false] {
        let mut app = opened();
        if typed_in_the_box {
            type_answer(&mut app, "poll the log", 5);
        } else {
            press(&mut app, KeyCode::Char('p'));
            for c in "poll the log".chars() {
                press(&mut app, KeyCode::Char(c));
            }
            let sent = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
            assert_eq!(answers(&sent), 1, "TRIGGER ABSENT");
            press(&mut app, KeyCode::Esc);
        }
        app.open_run(OTHER);
        app.update(pages(other_asked()));
        app.update(reply_to(10, Some(REFUSED)));
        assert_eq!(app.chat_text().as_deref(), Some(""));
        assert!(!screen(&app).contains("replaced by"), "{}", screen(&app));
        app.open_run(RUN);
        app.update(pages(asked()));
        assert_eq!(app.chat_text().as_deref(), Some("poll the log"));
        assert!(screen(&app).contains("replaced by"), "{}", screen(&app));
    }
}

/// The person is back at the run before the reply comes: the row still says that the answer is on its way, and the refusal gives it back.
#[test]
fn i1519_the_row_of_an_answer_on_its_way_is_there_after_a_look_at_another_run() {
    let mut app = opened();
    type_answer(&mut app, "poll the log", 5);
    app.open_run(OTHER);
    app.open_run(RUN);
    app.update(pages(asked()));
    assert!(on_its_way(&app, "poll the log"));
    app.update(reply_to(10, Some(REFUSED)));
    assert_eq!(app.chat_text().as_deref(), Some("poll the log"));
    assert!(!on_its_way(&app, "poll the log"));
}

/// The reply to the older answer comes while the person types the answer to the newer question: the typing goes on.
#[test]
fn i1519_a_late_reply_does_not_close_the_typing_screen_of_a_newer_question() {
    for refusal in [None, Some(REFUSED)] {
        let mut app = opened();
        type_answer(&mut app, "the first answer", 5);
        app.update(pages(vec![newer_question()]));
        press(&mut app, KeyCode::Char('p'));
        for c in "the second".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        app.update(reply_to(10, refusal));
        let s = screen(&app);
        assert!(s.contains("Ctrl-S sends"), "{s}");
        assert!(s.contains("the second"), "{s}");
    }
}

/// The run's events show that the service has the answer before its reply comes, and the app sends it once more. The reply that comes then settles the
/// row, also when the person looks at another run by then.
#[test]
fn i1519_a_reply_after_a_repeat_settles_the_row() {
    for away in [false, true] {
        let mut app = opened();
        type_answer(&mut app, "poll the log", 5);
        app.update(pages(vec![accepted()]));
        let sent: usize = (0..40).map(|_| answers(&tick(&mut app))).sum();
        assert!(sent > 0, "TRIGGER ABSENT: no repeat");
        assert!(on_its_way(&app, "poll the log"), "TRIGGER ABSENT");
        if away {
            app.open_run(OTHER);
        }
        app.update(reply_to(10, None));
        if away {
            app.open_run(RUN);
            app.update(pages(asked()));
        }
        assert!(!on_its_way(&app, "poll the log"), "{}", screen(&app));
    }
}

/// The answer was written on the typing screen, and the person is back on the run screen when its refusal comes: the text is in the message box, and
/// it is still there once the question has closed.
#[test]
fn i1519_a_refusal_after_the_typing_screen_was_left_gives_the_text_back() {
    let mut app = opened();
    press(&mut app, KeyCode::Char('p'));
    for c in "poll the log".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    let sent = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    assert_eq!(answers(&sent), 1, "TRIGGER ABSENT");
    press(&mut app, KeyCode::Esc);
    app.update(reply_to(10, Some(REFUSED)));
    app.update(pages(vec![newer_question()]));
    assert_eq!(app.chat_text().as_deref(), Some("poll the log"));
}

/// Failures that leave open whether the service has the answer: a gateway that gave up, and a connection that ended.
const LOST: [&str; 2] = ["HTTP 503: retry (unavailable)", "the connection was closed"];

/// Refusals for good of an answer to a question that has one, and of one to a run that has ended.
const ALREADY_ANSWERED: &str =
    "HTTP 409: this question was already answered with a message (already-answered)";
const RUN_FINISHED: &str =
    "HTTP 409: the run is complete; it is not waiting for you (run-finished)";

/// Writes `text` on the typing screen and sends it with Ctrl-S; the typing screen stays open.
fn write_answer(app: &mut App, text: &str) {
    press(app, KeyCode::Char('p'));
    for c in text.chars() {
        press(app, KeyCode::Char(c));
    }
    assert_eq!(ctrl_s(app), 1, "TRIGGER ABSENT: {}", screen(app));
}

/// The read of the run that follows finds nothing new.
fn next_read(app: &mut App) {
    app.update(pages(vec![]));
}

fn ctrl_s(app: &mut App) -> usize {
    answers(&app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL)))
}

/// The text goes out from the message box, or from the typing screen, which is left then.
fn answer_from(app: &mut App, the_box: bool, text: &str) {
    if the_box {
        type_answer(app, text, 5);
    } else {
        write_answer(app, text);
        press(app, KeyCode::Esc);
    }
}

/// The session of question 10 is lost, and a new one follows.
fn session_lost(n: u32) -> Envelope {
    harness(
        n,
        EventType::RunWaiting,
        json!({"kind": "session-lost", "session": 1, "decidedAt": "2026-10-15T13:52:00Z", "cause": "no-heartbeat",
               "silenceS": 600, "lostInARow": 1, "then": "restart", "nextSession": 2}),
    )
}

/// Question 10 closed.
fn closed(n: u32, how: &str) -> Envelope {
    event(
        n,
        EventType::TurnProgress,
        Authority::Agent,
        json!({"turn": 1, "kind": "input-closed", "requestId": id(10), "how": how, "waitedS": 60}),
    )
}

/// The service may hold the answer whose reply was lost: the box says that it is on its way, and neither Enter nor Ctrl-S sends a text to the
/// question, whichever screen it was written on.
#[test]
fn i1519_a_lost_reply_leaves_the_answer_on_its_way() {
    for why in LOST {
        for the_box in [true, false] {
            let mut app = opened();
            answer_from(&mut app, the_box, "poll the log");
            app.update(reply_to(10, Some(why)));
            assert_eq!(app.chat_text().as_deref(), Some(""), "{why} {the_box}");
            let s = screen(&app);
            assert!(s.contains("poll the log \u{2014} on its way"), "{s}");
            // Another text is typed: it stays in the box.
            press(&mut app, KeyCode::Char('i'));
            assert!(
                screen(&app).contains("your answer is on its way"),
                "{}",
                screen(&app)
            );
            for c in "or not".chars() {
                press(&mut app, KeyCode::Char(c));
            }
            let later = std::time::Instant::now() + std::time::Duration::from_secs(20);
            let sent = app.handle_key_at(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), later);
            assert!(sent.is_empty(), "{sent:?}");
            assert_eq!(app.chat_text().as_deref(), Some("or not"));
            // The session took it: the row goes, and the text does not come back.
            app.update(pages(vec![accepted()]));
            app.update(pages(vec![taken()]));
            tick(&mut app);
            assert_eq!(app.chat_text().as_deref(), Some("or not"));
            assert!(!screen(&app).contains("on its way"), "{}", screen(&app));
        }
    }
}

/// The same while the typing screen is still open: it says that the answer is on its way, and Ctrl-S sends nothing.
#[test]
fn i1519_the_typing_screen_sends_no_second_text_after_a_lost_reply() {
    for why in LOST {
        let mut app = opened();
        write_answer(&mut app, "poll the log");
        app.update(reply_to(10, Some(why)));
        press(&mut app, KeyCode::Char('x'));
        assert_eq!(ctrl_s(&mut app), 0, "{why}");
        let s = screen(&app);
        assert!(
            s.contains("on its way") && s.contains("poll the log"),
            "{s}"
        );
        assert!(!s.contains("poll the logx"), "{s}");
    }
}

/// The same for a reply that is lost while another run is on the screen.
#[test]
fn i1519_a_lost_reply_away_from_the_run_leaves_the_answer_on_its_way() {
    for why in LOST {
        for the_box in [true, false] {
            let mut app = opened();
            answer_from(&mut app, the_box, "poll the log");
            app.open_run(OTHER);
            app.update(pages(other_asked()));
            app.update(reply_to(10, Some(why)));
            app.open_run(RUN);
            app.update(pages(asked()));
            assert_eq!(app.chat_text().as_deref(), Some(""), "{why} {the_box}");
            let s = screen(&app);
            assert!(s.contains("poll the log \u{2014} on its way"), "{s}");
        }
    }
}

/// The service never got the answer, so the question stays open: the app sends the same answer again until the service replies, and a refusal gives
/// the text back.
#[test]
fn i1519_an_answer_the_service_never_got_is_sent_again() {
    for refusal in [None, Some(REFUSED)] {
        let mut app = opened();
        type_answer(&mut app, "poll the log", 5);
        for _ in 0..2 {
            app.update(reply_to(10, Some(LOST[0])));
            next_read(&mut app);
            let mut sent = (0..20).flat_map(|_| tick(&mut app));
            let again = sent.find(|e| matches!(e, Effect::Answer { .. }));
            let Some(Effect::Answer { run_id, answer }) = again else {
                panic!("the answer is never sent again");
            };
            assert_eq!(
                (run_id.as_str(), &answer.request_id, answer.text.as_deref()),
                (RUN, &id(10), Some("poll the log"))
            );
        }
        app.update(reply_to(10, refusal));
        let back = if refusal.is_some() {
            "poll the log"
        } else {
            ""
        };
        assert_eq!(app.chat_text().as_deref(), Some(back));
        assert!(!screen(&app).contains("\u{2014} on its way"));
        let more: usize = (0..40).map(|_| answers(&tick(&mut app))).sum();
        assert_eq!(more, 0, "sent again after the service replied");
    }
}

/// The run's events show that no session took the answer: its text comes back then, once. That holds for an answer the service had accepted, for one
/// it never stored, and when the question was answered with something else.
#[test]
fn i1519_the_text_comes_back_when_the_events_show_that_no_session_took_it() {
    let not_asked = event(
        13,
        EventType::TurnProgress,
        Authority::Agent,
        json!({"turn": 1, "kind": "input-ignored", "requestId": id(10), "why": "unknown-request"}),
    );
    for (label, words) in [
        ("lost session", vec![accepted(), session_lost(12)]),
        (
            "another session got it",
            vec![accepted(), session_lost(12), not_asked],
        ),
        ("never stored", vec![closed(12, "expired")]),
        (
            "another answer",
            vec![finish_accepted(), closed(12, "finish")],
        ),
    ] {
        for the_box in [true, false] {
            let mut app = opened();
            answer_from(&mut app, the_box, "poll the log");
            app.update(reply_to(10, Some(LOST[0])));
            app.update(pages(words.clone()));
            next_read(&mut app);
            assert_eq!(
                app.chat_text().as_deref(),
                Some("poll the log"),
                "{label} {the_box}: {}",
                screen(&app)
            );
            assert!(!screen(&app).contains("\u{2014} on its way"), "{label}");
            press(&mut app, KeyCode::Char('i'));
            app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
            next_read(&mut app);
            assert_eq!(app.chat_text().as_deref(), Some(""), "{label}: twice");
        }
    }
}

/// One read asks for the two logs side by side, so the word that the session is lost can come before the worker's words that it took and used the
/// answer. The text waits for the next read.
#[test]
fn i1519_the_text_does_not_come_back_from_half_a_read() {
    let mut app = opened();
    type_answer(&mut app, "poll the log", 5);
    app.update(reply_to(10, Some(LOST[0])));
    let looks = app.update(pages(vec![accepted(), session_lost(14)]));
    assert!(
        looks.iter().any(|e| matches!(e, Effect::Poll { .. })),
        "the next read follows at once: {looks:?}"
    );
    app.update(pages(vec![taken(), received(13)]));
    next_read(&mut app);
    assert_eq!(app.chat_text().as_deref(), Some(""));
    assert!(!screen(&app).contains("on its way"), "{}", screen(&app));
}

/// The service accepted the answer, also one of the typing screen, and its session was lost before it took it: the text comes back, also after a look
/// at another run.
#[test]
fn i1519_an_accepted_answer_that_no_session_took_comes_back() {
    for the_box in [true, false] {
        for away in [false, true] {
            let mut app = opened();
            answer_from(&mut app, the_box, "poll the log");
            app.update(reply_to(10, None));
            assert_eq!(app.chat_text().as_deref(), Some(""));
            let mut events = vec![accepted(), session_lost(12)];
            if away {
                app.open_run(OTHER);
                app.open_run(RUN);
                events.splice(0..0, asked());
            }
            app.update(pages(events));
            next_read(&mut app);
            assert_eq!(
                app.chat_text().as_deref(),
                Some("poll the log"),
                "box {the_box}, away {away}"
            );
        }
    }
}

/// The question closes while the person is on the typing screen: Esc takes the text to the message box, after a refusal and when it was never sent.
#[test]
fn i1519_esc_on_the_typing_screen_of_a_closed_question_keeps_the_text() {
    for refused in [true, false] {
        let mut app = opened();
        if refused {
            write_answer(&mut app, "poll the log");
        } else {
            press(&mut app, KeyCode::Char('p'));
            for c in "poll the log".chars() {
                press(&mut app, KeyCode::Char(c));
            }
        }
        app.update(pages(vec![closed(12, "expired")]));
        if refused {
            app.update(reply_to(10, Some(REFUSED)));
        }
        assert!(screen(&app).contains("this question is closed"));
        press(&mut app, KeyCode::Esc);
        assert_eq!(
            app.chat_text().as_deref(),
            Some("poll the log"),
            "refused {refused}"
        );
    }
}

/// The same when the person left the typing screen after the refusal and the question closed then.
#[test]
fn i1519_a_refused_text_outlives_its_question_after_esc() {
    let mut app = opened();
    write_answer(&mut app, "poll the log");
    app.update(reply_to(
        10,
        Some("HTTP 409: the run takes no answer now (no-live-session)"),
    ));
    press(&mut app, KeyCode::Esc);
    app.update(pages(vec![closed(12, "expired")]));
    assert_eq!(app.chat_text().as_deref(), Some("poll the log"));
}

/// What stays: Esc brings no text back that the service has or may have, or one Enter would send it twice. The events tell of the answer before the
/// reply comes, or in its place.
#[test]
fn i1519_esc_on_the_typing_screen_brings_no_sent_text_back() {
    for (reply, took) in [
        (None, false),
        (None, true),
        (Some(Some(LOST[0])), false),
        (Some(Some(LOST[0])), true),
        (Some(None), true),
    ] {
        let mut app = opened();
        write_answer(&mut app, "poll the log");
        app.update(pages(vec![accepted()]));
        if took {
            app.update(pages(vec![taken()]));
        }
        if let Some(reply) = reply {
            app.update(reply_to(10, reply));
        }
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.chat_text().as_deref(), Some(""), "{reply:?} {took}");
    }
}

/// A repeat is refused while another run is on the screen: its own run has the text and the reason when the person comes back.
#[test]
fn i1519_a_repeat_refused_away_from_the_run_gives_the_text_back_with_the_reason() {
    for the_box in [true, false] {
        let mut app = opened();
        answer_from(&mut app, the_box, "poll the log");
        app.update(reply_to(10, Some(LOST[0])));
        app.update(pages(vec![accepted()]));
        let sent: usize = (0..40).map(|_| answers(&tick(&mut app))).sum();
        assert!(sent > 0, "TRIGGER ABSENT: no repeat");
        app.open_run(OTHER);
        app.update(pages(other_asked()));
        app.update(reply_to(10, Some(REFUSED)));
        assert_eq!(app.chat_text().as_deref(), Some(""));
        assert!(!screen(&app).contains("replaced by"), "{}", screen(&app));
        app.open_run(RUN);
        app.update(pages(asked()));
        assert_eq!(app.chat_text().as_deref(), Some("poll the log"));
        assert!(screen(&app).contains("replaced by"), "{}", screen(&app));
    }
}

/// What stays: only this app sends an answer again whose reply was lost, so the end of the app says first that a text can be lost.
#[test]
fn i1519_the_end_of_the_app_warns_of_an_answer_on_its_way() {
    for away in [false, true] {
        let mut app = opened();
        type_answer(&mut app, "poll the log", 5);
        app.update(reply_to(10, Some(LOST[0])));
        if away {
            app.open_run(OTHER);
        }
        let mut quit = || app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(!quit().contains(&Effect::Quit), "away {away}");
        assert!(quit().contains(&Effect::Quit), "away {away}");
    }
}

/// The service took the first text, the person goes on writing on the typing screen, and the question closes: what was added is not lost.
#[test]
fn i1519_a_text_changed_after_it_was_sent_is_kept() {
    for on_the_typing_screen in [true, false] {
        let mut app = opened();
        write_answer(&mut app, "poll the log");
        app.update(reply_to(10, None));
        // No session says that it took it, and the keys come back.
        for _ in 0..20 {
            tick(&mut app);
        }
        press(&mut app, KeyCode::Char('p'));
        for c in " twice".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        assert!(
            screen(&app).contains("poll the log twice"),
            "TRIGGER ABSENT"
        );
        if !on_the_typing_screen {
            press(&mut app, KeyCode::Esc);
        }
        app.update(pages(vec![accepted()]));
        press(&mut app, KeyCode::Esc);
        app.open_run(OTHER);
        app.open_run(RUN);
        assert_eq!(app.chat_text().as_deref(), Some("poll the log twice"));
    }
}

/// Ctrl-C on the typing screen of a closed question: its text can still be sent, so the end of the app warns first, where the person sees it.
#[test]
fn i1519_the_end_of_the_app_warns_of_the_text_of_a_closed_question() {
    let mut app = opened();
    press(&mut app, KeyCode::Char('p'));
    for c in "poll the log".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    app.update(pages(vec![closed(12, "expired")]));
    let mut quit = || app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(!quit().contains(&Effect::Quit));
    assert!(
        screen(&app).contains("unsent text is lost"),
        "{}",
        screen(&app)
    );
}

/// The events show that the service has the answer whose reply was lost: nothing says any more that it is not confirmed, on this screen or after a look
/// at another run.
#[test]
fn i1519_an_answer_the_events_show_as_accepted_is_confirmed() {
    for the_box in [true, false] {
        for away in [false, true] {
            let mut app = opened();
            answer_from(&mut app, the_box, "poll the log");
            app.update(reply_to(10, Some(LOST[0])));
            let mut events = vec![accepted()];
            if away {
                app.open_run(OTHER);
                app.open_run(RUN);
                events.splice(0..0, asked());
            }
            app.update(pages(events));
            assert_eq!(app.chat_text().as_deref(), Some(""));
            let s = screen(&app);
            assert!(!s.contains("not confirmed"), "{s}");
            assert!(s.contains(WAITING), "{s}");
            let sent: usize = (0..40).map(|_| answers(&tick(&mut app))).sum();
            assert!(sent > 0, "the answer is never sent again");
        }
    }
}

/// The reply was lost while another run was on the screen, and the first read of the run shows what became of the answer: the notice does not go on
/// saying that it is on its way.
#[test]
fn i1519_the_notice_of_a_lost_reply_ends_with_the_doubt() {
    for words in [
        vec![accepted(), taken()],
        vec![accepted(), session_lost(12)],
        vec![closed(12, "expired")],
    ] {
        let mut app = opened();
        type_answer(&mut app, "poll the log", 5);
        app.open_run(OTHER);
        app.update(reply_to(10, Some(LOST[0])));
        app.open_run(RUN);
        assert!(screen(&app).contains(LOST[0]), "TRIGGER ABSENT");
        let mut events = asked();
        events.extend(words);
        app.update(pages(events));
        next_read(&mut app);
        assert!(!screen(&app).contains(LOST[0]), "{}", screen(&app));
    }
}

/// The session took the answer and said that it does not use it: nothing used the text, so it comes back.
#[test]
fn i1519_a_text_the_session_did_not_use_comes_back() {
    let ignored = event(
        13,
        EventType::TurnProgress,
        Authority::Agent,
        json!({"turn": 1, "kind": "input-ignored", "requestId": id(10), "why": "window-closed"}),
    );
    for the_box in [true, false] {
        let mut app = opened();
        answer_from(&mut app, the_box, "poll the log");
        app.update(reply_to(10, None));
        app.update(pages(vec![
            accepted(),
            taken(),
            ignored.clone(),
            closed(14, "expired"),
        ]));
        next_read(&mut app);
        assert_eq!(app.chat_text().as_deref(), Some("poll the log"));
    }
}

/// The same while the question is still open in the log, whatever the reason: also when the session had another answer already.
#[test]
fn i1519_an_ignored_text_comes_back_before_its_question_closes() {
    for why in ["limit", "already-answered"] {
        let mut app = opened();
        type_answer(&mut app, "poll the log", 5);
        app.update(reply_to(10, None));
        let ignored = json!({"turn": 1, "kind": "input-ignored", "requestId": id(10), "why": why});
        let ignored = event(13, EventType::TurnProgress, Authority::Agent, ignored);
        app.update(pages(vec![accepted(), taken(), ignored]));
        next_read(&mut app);
        assert_eq!(app.chat_text().as_deref(), Some("poll the log"), "{why}");
    }
}

/// A text that stands on the typing screen alone, refused or never sent, goes to the box of its run when the person opens another run.
#[test]
fn i1519_the_text_of_the_typing_screen_outlives_a_look_at_another_run() {
    let mut app = opened();
    write_answer(&mut app, "poll the log");
    app.update(reply_to(10, Some(REFUSED)));
    press(&mut app, KeyCode::Esc);
    app.open_run(OTHER);
    assert_eq!(app.chat_text().as_deref(), Some(""));
    app.open_run(RUN);
    assert_eq!(app.chat_text().as_deref(), Some("poll the log"));
}

/// More questions closed since than the events tell of: only the service knows what became of the answer, so the app asks it with the same answer.
#[test]
fn i1519_an_answer_the_events_no_longer_tell_of_is_asked_for() {
    let mut app = opened();
    type_answer(&mut app, "poll the log", 5);
    app.update(reply_to(10, Some(LOST[0])));
    app.open_run(OTHER);
    app.open_run(RUN);
    let mut events = asked();
    for n in 0..9 {
        let mut next = newer_question();
        next.event_id = id(30 + n);
        if let Payload::Inline { value } = &mut next.payload {
            value["requestId"] = json!(id(30 + n));
        }
        events.push(next);
    }
    app.update(pages(events));
    let mut sent = (0..20).flat_map(|_| tick(&mut app));
    let again = sent.find(|e| matches!(e, Effect::Answer { .. }));
    let Some(Effect::Answer { answer, .. }) = again else {
        panic!("nobody asks for the answer: {}", screen(&app));
    };
    assert_eq!(answer.request_id, id(10));
    app.update(reply_to(10, Some(REFUSED)));
    assert_eq!(app.chat_text().as_deref(), Some("poll the log"));
}

/// The keys came back and the person writes a second text to the same question, sent or not yet. When no session took the first one, both are there.
#[test]
fn i1519_a_second_text_to_the_question_does_not_drop_the_first() {
    for sent in [true, false] {
        let mut app = opened();
        type_answer(&mut app, "poll the log", 5);
        app.update(reply_to(10, None));
        for _ in 0..20 {
            tick(&mut app);
        }
        if sent {
            type_answer(&mut app, "or stop", 30);
            app.update(reply_to(10, Some(REFUSED)));
        } else {
            press(&mut app, KeyCode::Char('p'));
            for c in "or stop".chars() {
                press(&mut app, KeyCode::Char(c));
            }
        }
        app.update(pages(vec![accepted(), session_lost(12)]));
        next_read(&mut app);
        press(&mut app, KeyCode::Esc);
        app.open_run(OTHER);
        app.open_run(RUN);
        let text = app.chat_text().unwrap();
        assert!(
            text.contains("poll the log") && text.contains("or stop"),
            "sent {sent}: {text:?}"
        );
    }
}

/// The warning before the end goes with the next key, which takes the end back.
#[test]
fn i1519_the_warning_on_the_typing_screen_goes_with_the_next_key() {
    let mut app = opened();
    write_answer(&mut app, "poll the log");
    app.update(reply_to(10, Some(LOST[0])));
    app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    let s = screen(&app);
    assert!(s.contains("poll the log"), "the text is gone: {s}");
    assert!(s.contains("unsent text is lost"), "{s}");
    press(&mut app, KeyCode::Char('x'));
    let s = screen(&app);
    assert!(!s.contains("unsent text is lost"), "{s}");
    assert!(s.contains("on its way"), "{s}");
}

/// A short text comes back beside a draft that happens to hold its letters.
#[test]
fn i1519_a_short_text_comes_back_beside_a_draft_that_holds_its_letters() {
    let mut app = opened();
    type_answer(&mut app, "no", 5);
    press(&mut app, KeyCode::Char('i'));
    for c in "I do not know".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    app.update(reply_to(10, Some(REFUSED)));
    assert_eq!(app.chat_text().as_deref(), Some("no\nI do not know"));
}

/// The reply was lost, and another client answered the question in the same way: the events do not tell the two apart, the service does. It is asked,
/// also when a session has that answer, and the text comes back.
#[test]
fn i1519_another_clients_answer_of_the_same_kind_does_not_stand_for_ours() {
    for away in [false, true] {
        let mut app = opened();
        type_answer(&mut app, "poll the log", 5);
        app.update(reply_to(10, Some(LOST[0])));
        app.update(pages(vec![accepted(), taken()]));
        if away {
            app.open_run(OTHER);
            app.open_run(RUN);
            let mut events = asked();
            events.extend([accepted(), taken()]);
            app.update(pages(events));
        }
        let sent: usize = (0..20).map(|_| answers(&tick(&mut app))).sum();
        assert_eq!(sent, 1, "the service is asked once");
        let other =
            "HTTP 409: this question was already answered with a message (already-answered)";
        app.update(reply_to(10, Some(other)));
        assert_eq!(app.chat_text().as_deref(), Some("poll the log"));
    }
}

/// On the narrowest screen ham is made for, the row of an answer on its way still shows which text it is about.
#[test]
fn i1519_the_row_of_a_lost_reply_shows_its_text_on_a_narrow_screen() {
    let mut app = opened();
    type_answer(&mut app, "poll the log every minute", 5);
    app.update(reply_to(10, Some(LOST[0])));
    let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let cells = t.backend().buffer().content.chunks(80);
    let rows: Vec<String> = cells
        .map(|r| r.iter().map(ratatui::buffer::Cell::symbol).collect())
        .collect();
    let shows = |r: &String| r.contains("poll the log every minute") && r.contains("on its way");
    assert!(rows.iter().any(shows), "{}", rows.join("\n"));
}

/// The session was lost with the answer: it took it and did not come to use it, or its worker is an older one that does not say. The app says that
/// the answer was not used, so its text comes back.
#[test]
fn i1519_a_text_that_was_lost_with_its_session_comes_back() {
    for older_worker in [false, true] {
        let mut events = asked();
        if older_worker && let Payload::Inline { value } = &mut events[2].payload {
            value.as_object_mut().unwrap().remove("reportsTaken");
        }
        let mut app = App::new_direct("n".into(), None, DirectSettings::default());
        app.open_run(RUN);
        app.update(pages(events));
        type_answer(&mut app, "poll the log", 5);
        app.update(reply_to(10, None));
        let mut words = vec![accepted()];
        if !older_worker {
            words.push(taken());
        }
        words.push(session_lost(13));
        app.update(pages(words));
        next_read(&mut app);
        assert!(
            screen(&app).contains("lost before it used your answer"),
            "TRIGGER ABSENT: {}",
            screen(&app)
        );
        assert_eq!(
            app.chat_text().as_deref(),
            Some("poll the log"),
            "older worker {older_worker}"
        );
    }
}

/// The worker's words come one read after the other: it took the answer, and later it says that it does not use it, or its session is lost. That holds
/// after a look at another run too.
#[test]
fn i1519_a_taken_text_comes_back_when_a_later_read_says_that_it_was_not_used() {
    let ignored = event(
        13,
        EventType::TurnProgress,
        Authority::Agent,
        json!({"turn": 1, "kind": "input-ignored", "requestId": id(10), "why": "window-closed"}),
    );
    for later in [vec![ignored, closed(14, "expired")], vec![session_lost(13)]] {
        for away in [false, true] {
            let mut app = opened();
            type_answer(&mut app, "poll the log", 5);
            app.update(reply_to(10, None));
            app.update(pages(vec![accepted(), taken()]));
            next_read(&mut app);
            assert_eq!(app.chat_text().as_deref(), Some(""), "TRIGGER ABSENT");
            let mut events = later.clone();
            if away {
                app.open_run(OTHER);
                app.open_run(RUN);
                let known = asked().into_iter().chain([accepted(), taken()]);
                events.splice(0..0, known);
            }
            app.update(pages(events));
            next_read(&mut app);
            assert_eq!(
                app.chat_text().as_deref(),
                Some("poll the log"),
                "away {away}"
            );
        }
    }
}

/// What stays: the session took the answer, and it or the run ended with no other word. The app says that the session took it, so the text does not
/// come back: one Enter would send it again.
#[test]
fn i1519_a_taken_text_stays_away_when_the_run_or_its_session_ends() {
    let run_over = harness(14, EventType::RunCompleted, json!({"status": "complete"}));
    let session_over = harness(
        14,
        EventType::RunWaiting,
        json!({"kind": "session-ended", "session": 1, "reason": "time-limit", "then": "restart", "nextSession": 2,
               "endedAt": "2026-10-15T13:43:00Z"}),
    );
    for end in [run_over, session_over] {
        let mut app = opened();
        type_answer(&mut app, "poll the log", 5);
        app.update(reply_to(10, None));
        app.update(pages(vec![accepted(), taken(), end]));
        next_read(&mut app);
        next_read(&mut app);
        let s = screen(&app);
        assert!(
            s.contains("the session took your answer"),
            "TRIGGER ABSENT: {s}"
        );
        assert_eq!(app.chat_text().as_deref(), Some(""), "{s}");
    }
}

/// The session used the answer.
fn received(n: u32) -> Envelope {
    event(
        n,
        EventType::TurnProgress,
        Authority::Agent,
        json!({"turn": 1, "kind": "input-received", "requestId": id(10), "action": "continue_with_prompt", "textBytes": 12}),
    )
}

/// The text came back because no session took the answer: the app does not send it again beside the person.
#[test]
fn i1519_a_text_that_came_back_is_not_repeated() {
    let mut app = opened();
    type_answer(&mut app, "poll the log", 5);
    app.update(reply_to(10, Some(LOST[0])));
    app.update(pages(vec![accepted(), session_lost(12)]));
    next_read(&mut app);
    assert_eq!(
        app.chat_text().as_deref(),
        Some("poll the log"),
        "TRIGGER ABSENT"
    );
    let sent: usize = (0..40).map(|_| answers(&tick(&mut app))).sum();
    assert_eq!(sent, 0);
}

/// The question closed with an answer of this kind before the service replied: it is asked once whose answer that was. It says yes to the answer that
/// was taken, whatever became of the run, so every refusal for good gives the text back with its reason: that answer was another client's.
#[test]
fn i1519_the_service_says_whose_answer_a_closed_question_used() {
    for why in [ALREADY_ANSWERED, RUN_FINISHED] {
        for away in [false, true] {
            let mut app = opened();
            type_answer(&mut app, "poll the log", 5);
            app.update(reply_to(10, Some(LOST[0])));
            let end = harness(14, EventType::RunCompleted, json!({"status": "complete"}));
            let words = [accepted(), taken(), received(13), end];
            app.update(pages(words.to_vec()));
            let sent: usize = (0..20).map(|_| answers(&tick(&mut app))).sum();
            assert_eq!(sent, 1, "the service is asked once");
            if away {
                app.open_run(OTHER);
            }
            app.update(reply_to(10, Some(why)));
            if away {
                app.open_run(RUN);
            }
            assert_eq!(app.chat_text().as_deref(), Some("poll the log"), "{why}");
            assert!(screen(&app).contains(&why[..40]), "{}", screen(&app));
        }
    }
}

/// What stays: the service has confirmed the answer, and then it refuses the repeat, which carried the same text: no session took it, so the text comes
/// back with the reason. That is so while the events still say that it waits.
#[test]
fn i1519_a_refused_repeat_gives_a_confirmed_text_back_that_no_session_took() {
    for away in [false, true] {
        let mut app = opened();
        type_answer(&mut app, "poll the log", 5);
        app.update(reply_to(10, None));
        app.update(pages(vec![accepted()]));
        let repeated = (0..40).any(|_| answers(&tick(&mut app)) == 1);
        assert!(repeated, "TRIGGER ABSENT: no repeat");
        if away {
            app.open_run(OTHER);
        }
        app.update(reply_to(10, Some(RUN_FINISHED)));
        if away {
            app.open_run(RUN);
        }
        assert_eq!(app.chat_text().as_deref(), Some("poll the log"), "{away}");
        assert!(
            screen(&app).contains(&RUN_FINISHED[..40]),
            "{}",
            screen(&app)
        );
    }
}

/// What stays: a session took the confirmed answer while its repeat was out. The refusal of that repeat does not bring the text back.
#[test]
fn i1519_a_refused_repeat_brings_no_confirmed_and_taken_text_back() {
    let mut app = opened();
    type_answer(&mut app, "poll the log", 5);
    app.update(reply_to(10, None));
    app.update(pages(vec![accepted()]));
    let repeated = (0..40).any(|_| answers(&tick(&mut app)) == 1);
    assert!(repeated, "TRIGGER ABSENT: no repeat");
    app.update(pages(vec![taken()]));
    app.update(reply_to(10, Some(RUN_FINISHED)));
    assert_eq!(app.chat_text().as_deref(), Some(""));
}

/// The events told that a session took the answer; the service's late yes to a repeat does not say again that it waits.
#[test]
fn i1519_a_late_yes_does_not_say_that_a_taken_answer_waits() {
    let mut app = opened();
    type_answer(&mut app, "poll the log", 5);
    app.update(reply_to(10, Some(LOST[0])));
    app.update(pages(vec![accepted(), taken()]));
    let sent: usize = (0..20).map(|_| answers(&tick(&mut app))).sum();
    assert_eq!(sent, 1, "the service is asked once");
    app.update(reply_to(10, None));
    let s = screen(&app);
    assert!(!s.contains("was sent to the run"), "{s}");
    assert_eq!(app.chat_text().as_deref(), Some(""));
}

/// Another action opens the typing screen anew: the text written for the first one goes to the message box.
#[test]
fn i1519_another_action_does_not_drop_the_text_of_the_typing_screen() {
    let mut events = asked();
    if let Payload::Inline { value } = &mut events[2].payload {
        value["options"] = json!(["continue_with_prompt", "new_session_with_prompt", "finish"]);
    }
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.open_run(RUN);
    app.update(pages(events));
    press(&mut app, KeyCode::Char('p'));
    for c in "poll the log".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('s'));
    let s = screen(&app);
    assert!(s.contains("fresh session"), "TRIGGER ABSENT: {s}");
    assert_eq!(app.chat_text().as_deref(), Some("poll the log"));
}

/// Two texts went to one question, and the service took the second: the screen shows that one alone as the person's answer.
#[test]
fn i1519_the_screen_shows_the_newest_text_as_the_answer() {
    let mut app = opened();
    type_answer(&mut app, "poll the log", 5);
    app.update(reply_to(10, None));
    for _ in 0..20 {
        tick(&mut app);
    }
    type_answer(&mut app, "or stop", 30);
    app.update(reply_to(10, None));
    // While the question is open, and once the session has used the answer.
    for words in [vec![], vec![accepted(), taken(), received(13)]] {
        app.update(pages(words));
        let s = screen(&app);
        assert!(s.contains("or stop"), "TRIGGER ABSENT: {s}");
        assert!(!s.contains("poll the log"), "{s}");
    }
}

/// The service accepted a typed answer, no event told of it in time, and the keys came back. Then an answer without text goes out with `send`, and the
/// service refuses it because it has the text. The text stays sent: it is not in the box, and its row still follows the run's events.
fn refused_beside_an_accepted_text(send: fn(&mut App)) {
    for away in [false, true] {
        let mut events = asked();
        if let Payload::Inline { value } = &mut events[2].payload {
            value["options"] = json!([
                "continue_with_prompt",
                "new_session_with_prompt",
                "try_model",
                "finish"
            ]);
            value["models"] = json!([{"id": "us.anthropic.claude-sonnet-5-5", "name": "Claude Sonnet 5.5", "contextTokens": 1_000_000}]);
        }
        let mut app = App::new_direct("n".into(), None, DirectSettings::default());
        app.open_run(RUN);
        app.update(pages(events.clone()));
        type_answer(&mut app, "poll the log", 5);
        app.update(reply_to(10, None));
        for _ in 0..20 {
            tick(&mut app);
        }
        send(&mut app);
        if away {
            app.open_run(OTHER);
        }
        app.update(reply_to(10, Some(ALREADY_ANSWERED)));
        if away {
            app.open_run(RUN);
            app.update(pages(events));
        }
        assert_eq!(app.chat_text().as_deref(), Some(""), "away {away}");
        assert!(
            screen(&app).contains("already answered"),
            "{}",
            screen(&app)
        );
        // The row is still there: no session took the text, so it comes back now, once.
        app.update(pages(vec![accepted(), session_lost(12)]));
        next_read(&mut app);
        press(&mut app, KeyCode::Esc);
        assert_eq!(
            app.chat_text().as_deref(),
            Some("poll the log"),
            "away {away}"
        );
    }
}

#[test]
fn i1519_a_refused_finish_gives_no_accepted_text_back() {
    refused_beside_an_accepted_text(|app| assert_eq!(finish(app), 1, "TRIGGER ABSENT"));
}

#[test]
fn i1519_a_refused_model_without_text_gives_no_accepted_text_back() {
    refused_beside_an_accepted_text(|app| {
        press(app, KeyCode::Char('m'));
        press(app, KeyCode::Enter);
        assert_eq!(ctrl_s(app), 1, "TRIGGER ABSENT: {}", screen(app));
    });
}

#[test]
fn i1519_a_refused_session_without_text_gives_no_accepted_text_back() {
    refused_beside_an_accepted_text(|app| {
        press(app, KeyCode::Char('s'));
        assert_eq!(ctrl_s(app), 1, "TRIGGER ABSENT: {}", screen(app));
    });
}

/// The first request of a typed answer has no reply yet: only this app holds the text, so its end says first that the text can be lost. Once the
/// service has the answer, nothing is said.
#[test]
fn i1519_the_end_of_the_app_warns_while_the_first_request_is_out() {
    let quit = |app: &mut App| {
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))
            .contains(&Effect::Quit)
    };
    for the_box in [true, false] {
        for away in [false, true] {
            let sent = || {
                let mut app = opened();
                if the_box {
                    type_answer(&mut app, "poll the log", 5);
                } else {
                    write_answer(&mut app, "poll the log");
                }
                if away {
                    app.open_run(OTHER);
                }
                app
            };
            let mut app = sent();
            assert!(!quit(&mut app), "box {the_box}, away {away}");
            let s = screen(&app);
            assert!(s.contains("unsent text is lost"), "{s}");
            assert!(quit(&mut app), "box {the_box}, away {away}");
            // The typing screen keeps an accepted text for more words, and those are not sent.
            if the_box {
                let mut app = sent();
                app.update(reply_to(10, None));
                assert!(quit(&mut app), "away {away}: accepted");
            }
        }
    }
}

/// The reply was lost and the events tell of an answer of this kind: it can be another client's until the service replies, so the end of the app still
/// warns.
#[test]
fn i1519_the_end_of_the_app_warns_until_the_service_replies() {
    let quit = |app: &mut App| {
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))
            .contains(&Effect::Quit)
    };
    let mut app = opened();
    type_answer(&mut app, "poll the log", 5);
    app.update(reply_to(10, Some(LOST[0])));
    app.update(pages(vec![accepted(), taken()]));
    assert!(!quit(&mut app));
    let sent: usize = (0..20).map(|_| answers(&tick(&mut app))).sum();
    assert_eq!(sent, 1, "TRIGGER ABSENT: the service is asked");
    app.update(reply_to(10, None));
    assert!(quit(&mut app));
}

/// The accepted text shows in the events while an answer of another kind, with a text or without one, is still out, so the text is due for its repeat. The
/// refusal that comes then is about that answer: it brings its own text back and never the accepted one. A lost reply to an answer without text ends no
/// repeats.
#[test]
fn i1519_no_repeat_goes_out_beside_another_answer_to_the_question() {
    for (kind, own, why) in [
        ('f', "", ALREADY_ANSWERED),
        ('f', "", LOST[0]),
        ('s', "", ALREADY_ANSWERED),
        ('s', "", LOST[0]),
        ('s', "start over", ALREADY_ANSWERED),
        ('s', "poll the log", ALREADY_ANSWERED),
    ] {
        for away in [false, true] {
            let mut events = asked();
            if let Payload::Inline { value } = &mut events[2].payload {
                value["options"] =
                    json!(["continue_with_prompt", "new_session_with_prompt", "finish"]);
            }
            let mut app = App::new_direct("n".into(), None, DirectSettings::default());
            app.open_run(RUN);
            app.update(pages(events.clone()));
            type_answer(&mut app, "poll the log", 5);
            app.update(reply_to(10, None));
            for _ in 0..20 {
                tick(&mut app);
            }
            if kind == 'f' {
                assert_eq!(finish(&mut app), 1, "TRIGGER ABSENT");
            } else {
                press(&mut app, KeyCode::Char('s'));
                for c in own.chars() {
                    press(&mut app, KeyCode::Char(c));
                }
                assert_eq!(ctrl_s(&mut app), 1, "TRIGGER ABSENT");
                press(&mut app, KeyCode::Esc);
            }
            app.update(pages(vec![accepted()]));
            let beside: usize = (0..20).map(|_| answers(&tick(&mut app))).sum();
            if away {
                app.open_run(OTHER);
            }
            app.update(reply_to(10, Some(why)));
            if away {
                app.open_run(RUN);
                events.push(accepted());
                app.update(pages(events));
            }
            assert_eq!(app.chat_text().as_deref(), Some(own), "{kind} {away}");
            assert_eq!(beside, 0, "{kind} {away}");
            // The reply is read, and the accepted text goes on with its repeats.
            let sent: usize = (0..20).map(|_| answers(&tick(&mut app))).sum();
            assert!(sent > 0, "{kind} {away}: no repeat");
        }
    }
}

/// Two texts of one kind went to the question, and the events show an accepted answer while the second is still out: it is the first one's. The refusal
/// gives the second text back, so the app repeats the first text and never the one in the box.
#[test]
fn i1519_a_refused_second_text_is_not_repeated() {
    let mut app = opened();
    type_answer(&mut app, "poll the log", 5);
    app.update(reply_to(10, None));
    for _ in 0..20 {
        tick(&mut app);
    }
    type_answer(&mut app, "or stop", 30);
    app.update(pages(vec![accepted()]));
    tick(&mut app);
    app.update(reply_to(10, Some(ALREADY_ANSWERED)));
    next_read(&mut app);
    assert_eq!(app.chat_text().as_deref(), Some("or stop"));
    let mut sent = (0..20).flat_map(|_| tick(&mut app));
    let again = sent.find_map(|e| match e {
        Effect::Answer { answer, .. } => answer.text,
        _ => None,
    });
    assert_eq!(again.as_deref(), Some("poll the log"));
}

/// The events tell of an answer of this kind while the first request is still out, the session uses it and the question closes, and then the reply is
/// lost: that answer can be another client's, so the service is asked, and its refusal gives the text back.
#[test]
fn i1519_an_answer_whose_question_closed_before_the_lost_reply_is_asked_for() {
    for away in [false, true] {
        let mut app = opened();
        type_answer(&mut app, "poll the log", 5);
        app.update(pages(vec![accepted()]));
        assert_eq!(answers(&tick(&mut app)), 0, "TRIGGER ABSENT");
        let words = [
            taken(),
            received(13),
            closed(14, "answered:continue_with_prompt"),
        ];
        app.update(pages(words.to_vec()));
        tick(&mut app);
        if away {
            app.open_run(OTHER);
        }
        app.update(reply_to(10, Some(LOST[0])));
        if away {
            app.open_run(RUN);
            let events = asked().into_iter().chain([accepted()]).chain(words);
            app.update(pages(events.collect()));
        }
        next_read(&mut app);
        let sent: usize = (0..20).map(|_| answers(&tick(&mut app))).sum();
        assert_eq!(sent, 1, "away {away}: the service is asked once");
        app.update(reply_to(10, Some(ALREADY_ANSWERED)));
        assert_eq!(app.chat_text().as_deref(), Some("poll the log"));
    }
}

/// The events tell of another client's answer of this kind while the first request is out, and then the service refuses ours: the text is in the box, and
/// the app does not send it beside the person.
#[test]
fn i1519_a_text_that_the_first_reply_gave_back_is_not_repeated() {
    for away in [false, true] {
        let mut app = opened();
        type_answer(&mut app, "poll the log", 5);
        app.update(pages(vec![accepted()]));
        assert_eq!(answers(&tick(&mut app)), 0, "TRIGGER ABSENT");
        if away {
            app.open_run(OTHER);
        }
        app.update(reply_to(10, Some(ALREADY_ANSWERED)));
        if away {
            app.open_run(RUN);
            app.update(pages(asked().into_iter().chain([accepted()]).collect()));
        }
        // The read that the reply asked for: a repeat goes out only after one.
        next_read(&mut app);
        assert_eq!(app.chat_text().as_deref(), Some("poll the log"));
        let sent: usize = (0..40).map(|_| answers(&tick(&mut app))).sum();
        assert_eq!(sent, 0, "away {away}");
    }
}

/// The reply was lost, and the events show that another client's finish waits for the session: the text comes back after two reads, and the app does not
/// send it beside the person while that finish still waits.
#[test]
fn i1519_a_text_that_the_events_gave_back_is_not_repeated_beside_another_answer() {
    let mut app = opened();
    type_answer(&mut app, "poll the log", 5);
    app.update(reply_to(10, Some(LOST[0])));
    app.update(pages(vec![finish_accepted()]));
    next_read(&mut app);
    assert_eq!(app.chat_text().as_deref(), Some("poll the log"));
    let sent: usize = (0..40).map(|_| answers(&tick(&mut app))).sum();
    assert_eq!(sent, 0);
}

// ---- issue 1533: every answer keeps its own repeat ------------------------------------------------------------------------------------------

/// Plays 60 s of the run. `service` replies to each answer that goes out, by its text; returns the texts that went out.
fn repeats(app: &mut App, service: fn(&str) -> Option<&'static str>) -> Vec<String> {
    let mut out = vec![];
    for _ in 0..60 {
        for e in tick(app) {
            let Effect::Answer { answer, .. } = e else {
                continue;
            };
            let text = answer.text.unwrap_or_default();
            app.update(Msg::Answered {
                run_id: RUN.into(),
                request_id: answer.request_id.clone(),
                result: service(&text).map_or_else(
                    || {
                        Ok(InputAccepted {
                            run_id: RUN.into(),
                            request_id: answer.request_id,
                            state: "already-queued".into(),
                        })
                    },
                    |why| Err(why.into()),
                ),
            });
            next_read(app);
            out.push(text);
        }
    }
    out
}

/// The reply to the first answer was lost, a session used an answer of its kind, and the newer question is answered and confirmed.
fn first_lost_then_a_newer_answer(away: bool) -> App {
    let mut app = opened();
    type_answer(&mut app, "the first answer", 5);
    app.update(reply_to(10, Some(LOST[0])));
    app.update(pages(vec![
        accepted(),
        taken(),
        received(13),
        newer_question(),
    ]));
    type_answer(&mut app, "the second answer", 10);
    app.update(reply_to(30, None));
    next_read(&mut app);
    assert_eq!(app.chat_text().as_deref(), Some(""), "TRIGGER ABSENT");
    if away {
        app.open_run(OTHER);
        app.open_run(RUN);
        let words = [accepted(), taken(), received(13), newer_question()];
        app.update(pages(asked().into_iter().chain(words).collect()));
    }
    app
}

/// The answer that was taken is another client's: the service is still asked about the first text, and its refusal gives that text back.
#[test]
fn i1533_the_first_text_is_asked_about_after_a_newer_answer() {
    for away in [false, true] {
        let mut app = first_lost_then_a_newer_answer(away);
        let out = repeats(&mut app, |text| {
            (text == "the first answer").then_some(ALREADY_ANSWERED)
        });
        let asked = out.iter().filter(|t| *t == "the first answer").count();
        assert_eq!(asked, 1, "away {away}: the service is asked once: {out:?}");
        assert_eq!(app.chat_text().as_deref(), Some("the first answer"));
    }
}

/// The answer that was taken is ours: the service says so, and the end of the app warns of nothing.
#[test]
fn i1533_the_end_of_the_app_does_not_warn_of_a_used_answer_after_a_newer_one() {
    for away in [false, true] {
        let mut app = first_lost_then_a_newer_answer(away);
        repeats(&mut app, |_| None);
        let quit = app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(
            quit.contains(&Effect::Quit),
            "away {away}: {}",
            screen(&app)
        );
        assert_eq!(app.chat_text().as_deref(), Some(""));
    }
}

/// The service has the first text. The reply to a second one is lost, and its repeat is refused: the second text is in the box, and the first one goes
/// on with its repeats.
#[test]
fn i1533_the_accepted_text_is_repeated_after_a_lost_and_refused_second_one() {
    for away in [false, true] {
        let mut app = opened();
        type_answer(&mut app, "poll the log", 5);
        app.update(reply_to(10, None));
        for _ in 0..20 {
            tick(&mut app);
        }
        type_answer(&mut app, "or stop", 30);
        app.update(reply_to(10, Some(LOST[0])));
        app.update(pages(vec![accepted()]));
        if away {
            app.open_run(OTHER);
            app.open_run(RUN);
            app.update(pages(asked().into_iter().chain([accepted()]).collect()));
        }
        let out = repeats(&mut app, |text| {
            (text == "or stop").then_some(ALREADY_ANSWERED)
        });
        let refused = out.iter().position(|t| t == "or stop");
        let after = &out[refused.expect("TRIGGER ABSENT: the second text is not asked about")..];
        assert!(
            after.contains(&"poll the log".to_string()),
            "away {away}: the accepted text is not sent again: {out:?}"
        );
        assert_eq!(app.chat_text().as_deref(), Some("or stop"));
    }
}

/// What stays: an answer without text whose reply was lost gives the keys back, goes out again only once the events show that the service has one of
/// its kind, and a refusal ends its repeats.
#[test]
fn i1533_a_lost_finish_is_repeated_once_the_events_show_it() {
    for (refusal, most) in [(None, 5), (Some(RUN_FINISHED), 1)] {
        let mut app = opened();
        assert_eq!(finish(&mut app), 1);
        app.update(reply_to(10, Some(LOST[0])));
        next_read(&mut app);
        assert_eq!(repeats(&mut app, |_| None), Vec::<String>::new());
        app.update(pages(vec![finish_accepted()]));
        let service: fn(&str) -> Option<&'static str> = if refusal.is_some() {
            |_| Some(RUN_FINISHED)
        } else {
            |_| None
        };
        let sent = repeats(&mut app, service).len();
        assert!((1..=most).contains(&sent), "{refusal:?}: {sent}");
        assert_eq!(app.chat_text().as_deref(), Some(""));
    }
}

/// What stays: the reply to a text of the typing screen was lost and its repeat is confirmed: the typing screen gives the text up, and the end of the
/// app warns of nothing.
#[test]
fn i1533_a_confirmed_repeat_leaves_no_text_on_the_typing_screen() {
    let mut app = opened();
    write_answer(&mut app, "poll the log");
    app.update(reply_to(10, Some(LOST[0])));
    next_read(&mut app);
    assert_eq!(repeats(&mut app, |_| None), ["poll the log"]);
    let quit = app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(quit.contains(&Effect::Quit), "{}", screen(&app));
}

/// What stays: the events show the accepted first text while the first request of a second one of its kind is out. Neither goes out again before the
/// reply comes.
#[test]
fn i1533_no_repeat_of_a_second_text_whose_first_request_is_out() {
    let mut app = opened();
    type_answer(&mut app, "poll the log", 5);
    app.update(reply_to(10, None));
    for _ in 0..20 {
        tick(&mut app);
    }
    type_answer(&mut app, "or stop", 30);
    app.update(pages(vec![accepted()]));
    let beside: usize = (0..40).map(|_| answers(&tick(&mut app))).sum();
    assert_eq!(beside, 0);
    app.update(reply_to(10, Some(ALREADY_ANSWERED)));
    next_read(&mut app);
    assert_eq!(app.chat_text().as_deref(), Some("or stop"));
}

/// What stays: the reply to the first request comes while the repeat is out: the text stands in the conversation from then on.
#[test]
fn i1533_a_first_reply_beside_the_repeat_puts_the_text_in_the_conversation() {
    let mut app = opened();
    type_answer(&mut app, "poll the log", 5);
    app.update(pages(vec![accepted()]));
    let repeated = (0..40).any(|_| answers(&tick(&mut app)) == 1);
    assert!(repeated, "TRIGGER ABSENT: no repeat");
    app.update(reply_to(10, None));
    let s = screen(&app);
    assert!(s.contains("you      poll the log"), "{s}");
}

/// A draft for the question stands on the typing screen while another text answers it from the box. The reply is lost and the repeat is confirmed: the
/// draft was never sent, so it is still there.
#[test]
fn i1533_a_confirmed_repeat_keeps_another_draft_of_the_typing_screen() {
    let mut app = opened();
    press(&mut app, KeyCode::Char('p'));
    for c in "a draft".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    press(&mut app, KeyCode::Esc);
    type_answer(&mut app, "poll the log", 5);
    app.update(reply_to(10, Some(LOST[0])));
    next_read(&mut app);
    assert_eq!(repeats(&mut app, |_| None), ["poll the log"]);
    app.update(pages(vec![closed(12, "expired")]));
    let text = app.chat_text().unwrap();
    assert!(text.contains("a draft"), "the draft is gone: {text:?}");
}

/// A finish went out and its reply was lost; then the question closes under an empty typing screen: no text of that screen was sent.
#[test]
fn i1533_an_empty_typing_screen_does_not_say_that_its_answer_was_sent() {
    let mut app = opened();
    assert_eq!(finish(&mut app), 1);
    app.update(reply_to(10, Some(LOST[0])));
    next_read(&mut app);
    press(&mut app, KeyCode::Char('p'));
    app.update(pages(vec![closed(12, "expired")]));
    let s = screen(&app);
    assert!(s.contains("this question is closed"), "TRIGGER ABSENT: {s}");
    assert!(!s.contains("your answer was sent"), "{s}");
}

/// What stays: the service took a second text to the question after the first one, so the first is not sent again beside it.
#[test]
fn i1533_the_first_text_is_not_repeated_once_the_service_took_the_second() {
    let mut app = opened();
    type_answer(&mut app, "poll the log", 5);
    app.update(reply_to(10, None));
    for _ in 0..20 {
        tick(&mut app);
    }
    type_answer(&mut app, "or stop", 30);
    app.update(reply_to(10, None));
    app.update(pages(vec![accepted()]));
    let out = repeats(&mut app, |text| {
        (text == "poll the log").then_some(ALREADY_ANSWERED)
    });
    assert!(!out.is_empty(), "TRIGGER ABSENT: no repeat");
    assert!(out.iter().all(|t| t == "or stop"), "{out:?}");
    assert_eq!(app.chat_text().as_deref(), Some(""));
}

/// What stays: a finish whose reply was lost is not sent again when the events show that an answer of another kind waits.
#[test]
fn i1533_a_lost_finish_is_not_repeated_beside_an_answer_of_another_kind() {
    let mut app = opened();
    assert_eq!(finish(&mut app), 1);
    app.update(reply_to(10, Some(LOST[0])));
    app.update(pages(vec![accepted()]));
    assert_eq!(repeats(&mut app, |_| None), Vec::<String>::new());
}
