//! Issue 1375, the words that say what follows a session, once several sessions can make the report (issue 1339) and a later session can be
//! refused before it starts: the event of the delivery (`goal.status`, `active`, `delivering`) says that the run ends, a report that goes on
//! stays a report, and the end of a session closes the question it asked.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct_input::{Follows, SessionWord, fold_input};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use serde_json::{Value, json};

fn id(n: u32) -> String {
    format!("01M5A2R7K3C9XJ4D8E6F{n:06}")
}

fn event(n: u32, t: EventType, authority: Authority, value: Value) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: id(n),
        run_id: "01K5ZQ4T8M3N6P7R9S0V1W2X3Y".into(),
        task_id: None,
        agent_id: (authority == Authority::Agent).then(|| "direct".to_string()),
        seq: u64::from(n),
        ts: "2026-10-15T13:41:00Z".into(),
        event_type: t,
        authority,
        payload: Payload::Inline { value },
    }
}

fn agent(n: u32, value: Value) -> Envelope {
    event(n, EventType::TurnProgress, Authority::Agent, value)
}

fn question(n: u32) -> Envelope {
    let v = json!({"turn": 1, "kind": "needs-input", "requestId": id(n), "n": 1, "reason": "engine_stop", "title": "t",
        "blocking": true, "options": ["continue_with_prompt", "finish"], "canContinue": true, "waitS": 1800, "reportsTaken": true});
    agent(n, v)
}

fn accepted(n: u32, q: u32) -> Envelope {
    let v = json!({"kind": "answer-accepted", "requestId": id(q), "action": "continue_with_prompt", "acceptedAt": "2026-10-15T13:42:00Z"});
    event(n, EventType::RunWaiting, Authority::Harness, v)
}

/// The service's word of `kind` on session `session`; `then` is `restart` or `end`.
fn word(n: u32, kind: &str, session: u32, reason: &str, then: &str) -> Envelope {
    let v = json!({"kind": kind, "session": session, "decidedAt": "2026-10-15T13:52:00Z", "reason": reason, "then": then});
    event(n, EventType::RunWaiting, Authority::Harness, v)
}

fn ended(n: u32, session: u32, reason: &str, then: &str) -> Envelope {
    word(n, "session-ended", session, reason, then)
}

fn lost(n: u32, session: u32, then: &str) -> Envelope {
    word(n, "session-lost", session, "", then)
}

fn started(n: u32, session: u32) -> Envelope {
    let v = json!({"turn": 1, "session": session});
    event(n, EventType::TurnStarted, Authority::Agent, v)
}

/// `plan-delivery`: the run delivers what it has.
fn delivers(n: u32) -> Envelope {
    let v = json!({"status": "active", "phase": "delivering"});
    event(n, EventType::GoalStatus, Authority::Harness, v)
}

fn closed(events: &[Envelope]) -> Value {
    let v = serde_json::to_value(fold_input(events)).unwrap();
    assert!(v["open"].is_null() && v["answered"].is_null(), "{v}");
    v["closed"][0].clone()
}

/// The session after a lost one was refused before it started: no word names it, and the delivery says that the run ends.
#[test]
fn i1375_the_delivery_says_that_no_session_follows() {
    let told = [lost(20, 1, "restart"), delivers(30)];
    for at in [1, 2] {
        assert_eq!(SessionWord::of(&told).after(at), Some(Follows::End), "{at}");
    }
    for answered in [false, true] {
        let mut events = vec![question(10)];
        events.extend(answered.then(|| accepted(11, 10)));
        events.extend(told.clone());
        let c = closed(&events);
        assert_eq!(c["how"], "session-lost", "{c}");
        assert_eq!(c["then"], "end", "{c}");
    }
    // The report session that was announced was refused: no report is made.
    let told = [ended(20, 1, "engine-stop", "restart"), delivers(30)];
    assert_eq!(SessionWord::of(&told).after(2), Some(Follows::End));
}

/// One session can still follow a delivery: the repair of a found secret. Its announcement takes the word back.
#[test]
fn i1375_the_repair_session_takes_the_end_back() {
    let before = || vec![ended(20, 1, "engine-stop", "end"), delivers(30)];
    let mut events = before();
    events.push(word(40, "secret-repair", 2, "", ""));
    assert_eq!(SessionWord::of(&events).after(1), Some(Follows::Session));
    // The repair session runs: nothing is said about what follows it.
    assert_eq!(SessionWord::of(&events).after(2), None);
    events.push(word(41, "older-worker", 2, "", ""));
    assert_eq!(SessionWord::of(&events).after(1), Some(Follows::End));
    // The start of a later session says it too.
    let mut events = before();
    events.push(started(40, 2));
    assert_eq!(SessionWord::of(&events).after(1), Some(Follows::Session));
    assert_eq!(SessionWord::of(&events).after(2), None);
}

/// Only the service's own word on the run counts. This pins what stays.
#[test]
fn i1375_no_other_status_says_that_the_run_ends() {
    let green = json!({"status": "active", "phase": "green"});
    let mut task = delivers(30);
    task.task_id = Some("root".into());
    let mut agents = delivers(30);
    agents.authority = Authority::Agent;
    for e in [
        event(30, EventType::GoalStatus, Authority::Harness, green),
        task,
        agents,
    ] {
        let told = [lost(20, 1, "restart"), e];
        assert_eq!(
            SessionWord::of(&told).after(1),
            Some(Follows::Session),
            "{told:?}"
        );
    }
}

/// Issue 1339: a report session that hands the rest of the report to another one is followed by a session that makes only the report.
#[test]
fn i1375_a_report_over_several_sessions_stays_a_report() {
    let first = ended(20, 1, "engine-stop", "restart");
    let part = |n: u32, session: u32| ended(n, session, "test-report", "restart");
    for (told, at) in [
        (vec![first.clone(), part(21, 2)], 3),
        (
            vec![first.clone(), part(21, 2), started(22, 3), part(23, 3)],
            4,
        ),
        (vec![first.clone(), part(21, 2), lost(22, 3, "restart")], 4),
        // The first word is out of the page that was read.
        (vec![part(21, 2)], 3),
    ] {
        assert_eq!(
            SessionWord::of(&told).after(at),
            Some(Follows::Report),
            "{told:?}"
        );
    }
    // The report is made: the run ends.
    let over = [first, part(21, 2), ended(22, 3, "test-report", "end")];
    assert_eq!(SessionWord::of(&over).after(3), Some(Follows::End));
}

/// The service says that the session ended and that no session asks again, and the log holds no close of the question it asked: nobody can
/// answer it any more. After a hand-over (issue 1368) the start of the next session closes it, and no session was lost.
#[test]
fn i1375_the_end_of_the_session_closes_its_question() {
    let hand_over = vec![ended(20, 1, "time-limit", "restart"), started(21, 2)];
    for (told, says) in [
        (vec![ended(20, 1, "run-time", "end")], "end"),
        (hand_over, "restart"),
        // Only the test report follows: no session asks again.
        (vec![ended(20, 1, "engine-stop", "restart")], "end"),
    ] {
        for answered in [false, true] {
            let mut events = vec![question(10)];
            events.extend(answered.then(|| accepted(11, 10)));
            events.extend(told.clone());
            let c = closed(&events);
            assert_eq!(c["how"], "session-ended", "{c}");
            assert_eq!(c["then"], says, "{c}");
            if answered {
                assert_eq!(c["answer"]["state"], "not-taken", "{c}");
            }
        }
    }
    // No word on the session at all: the run delivers, so the session is over.
    let c = closed(&[question(10), delivers(20)]);
    assert_eq!(
        (&c["how"], &c["then"]),
        (&json!("session-ended"), &json!("end")),
        "{c}"
    );
    // A word on an earlier session closes no question of a later one.
    let v = fold_input(&[
        started(9, 2),
        question(10),
        ended(20, 1, "time-limit", "restart"),
    ]);
    assert!(v.open.is_some(), "{v:?}");
}

/// The worker says how its question closed, and its word stands in whatever order the two clocks put the events. The first order pins what
/// stays.
#[test]
fn i1375_the_workers_own_close_stands() {
    let how = |n: u32| {
        agent(
            n,
            json!({"turn": 1, "kind": "input-closed", "requestId": id(10), "how": "deadline"}),
        )
    };
    let took = |n: u32| {
        agent(
            n,
            json!({"turn": 1, "kind": "input-received", "requestId": id(10), "action": "continue_with_prompt"}),
        )
    };
    for (own, says) in [
        (how(15), "deadline"),
        (how(25), "deadline"),
        (took(25), "answered:continue_with_prompt"),
    ] {
        let c = closed(&[question(10), own, ended(20, 1, "run-time", "end")]);
        assert_eq!(c["how"], says, "{c}");
    }
}

/// The session handed over and the user stopped the run before the next one started: none starts, so the question waits for nobody.
#[test]
fn i1375_a_cancel_after_a_hand_over_closes_the_question() {
    let cancel = |n: u32| {
        let v = json!({"kind": "cancel-recorded", "requestedAt": "2026-10-15T13:53:00Z"});
        event(n, EventType::RunWaiting, Authority::Harness, v)
    };
    for told in [
        vec![ended(20, 1, "time-limit", "restart"), cancel(21)],
        vec![cancel(19), ended(20, 1, "time-limit", "restart")],
    ] {
        let mut events = vec![question(10)];
        events.extend(told);
        let c = closed(&events);
        assert_eq!(c["how"], "session-ended", "{c}");
        assert_eq!(c["then"], "end", "{c}");
    }
}

/// The session handed over with an answer that it never used: the next session does not know the question, so the answer waits for nothing,
/// and a `finish` that was not used ends nothing.
#[test]
fn i1375_an_answer_does_not_wait_over_a_hand_over() {
    let c = closed(&[
        question(10),
        accepted(11, 10),
        ended(20, 1, "time-limit", "restart"),
    ]);
    assert_eq!(c["how"], "session-ended", "{c}");
    assert_eq!(c["then"], "restart", "{c}");
    assert_eq!(c["answer"]["state"], "not-taken", "{c}");
}

/// The session that asked handed over, and the next one was lost before it wrote its start: the question's own session was not lost.
#[test]
fn i1375_the_loss_of_the_next_session_is_not_the_loss_of_the_one_that_asked() {
    let over = ended(20, 1, "time-limit", "restart");
    let c = closed(&[question(10), over, lost(30, 2, "restart")]);
    assert_eq!(c["how"], "session-ended", "{c}");
    assert_eq!(c["then"], "restart", "{c}");
}

/// The run delivers: "the run ends" is the word of its last session. A question of an earlier session, which another one followed, says neither
/// that nor that a session asks again. The question of the last session keeps the word, which pins what stays.
#[test]
fn i1375_the_delivery_ends_only_the_question_of_the_last_session() {
    let over = ended(20, 1, "time-limit", "restart");
    for (first, how) in [
        (lost(20, 1, "restart"), "session-lost"),
        (over, "session-ended"),
    ] {
        for answered in [false, true] {
            let mut events = vec![question(10)];
            events.extend(answered.then(|| accepted(11, 10)));
            events.extend([first.clone(), started(21, 2), question(30)]);
            events.extend([lost(40, 2, "restart"), delivers(50)]);
            let v = serde_json::to_value(fold_input(&events)).unwrap();
            let c = &v["closed"];
            assert_eq!(c[0]["how"], how, "{c}");
            assert!(c[0]["then"].is_null(), "{how}, answered {answered}: {c}");
            assert_eq!(c[1]["then"], "end", "{how}, answered {answered}: {c}");
        }
    }
}

/// The start of the session after the one that asked never ran, and the run has no time for another one: no session followed, so the run ends
/// with the session that asked.
#[test]
fn i1375_a_session_that_never_ran_is_not_the_last_one() {
    let told = [
        question(10),
        lost(20, 1, "restart"),
        lost(30, 2, "end"),
        delivers(40),
    ];
    let c = closed(&told);
    assert_eq!(c["then"], "end", "{c}");
    // One that sent a heartbeat did run.
    let mut second = lost(30, 2, "end");
    if let Payload::Inline { value } = &mut second.payload {
        value["lastHeartbeatAt"] = json!("2026-10-15T13:50:00Z");
    }
    let c = closed(&[question(10), lost(20, 1, "restart"), second, delivers(40)]);
    assert!(c["then"].is_null(), "{c}");
}

/// A worker of an earlier release names no session at its start. The service's word on the loss names the session that asked the open question.
#[test]
fn i1375_a_worker_without_session_numbers_keeps_the_end_of_its_last_question() {
    let start = |n: u32| {
        event(
            n,
            EventType::TurnStarted,
            Authority::Agent,
            json!({"turn": 1}),
        )
    };
    let mut second = lost(30, 2, "end");
    if let Payload::Inline { value } = &mut second.payload {
        value["lastHeartbeatAt"] = json!("2026-10-15T13:50:00Z");
    }
    let told = [
        start(9),
        lost(20, 1, "restart"),
        start(21),
        question(25),
        second,
        delivers(40),
    ];
    let c = closed(&told);
    assert_eq!(c["how"], "session-lost", "{c}");
    assert_eq!(c["then"], "end", "{c}");
}
