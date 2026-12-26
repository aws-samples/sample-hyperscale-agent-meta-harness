//! Issue 1375: an answer's state is one truth. The service writes one harness event when it accepts an answer (`run.waiting`, kind
//! `answer-accepted`), the worker writes one when it takes the answer from the queue (`turn.progress` with the member `answerTaken`), and
//! `fold_input` alone derives the state every reader shows: a question is open, answered and waiting to be taken, or taken. An answer no
//! session took by the end of the run says so. A worker that does not say it reports the taking (no `reportsTaken` in its question) leaves
//! the state at `answered`, never `not-taken`.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct_input::fold_input;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use serde_json::{Value, json};

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";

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
        ts: format!("2026-10-15T13:41:{:02}Z", n % 60),
        event_type: t,
        authority,
        payload: Payload::Inline { value },
    }
}

fn agent(n: u32, value: Value) -> Envelope {
    event(n, EventType::TurnProgress, Authority::Agent, value)
}

fn harness(n: u32, value: Value) -> Envelope {
    event(n, EventType::RunWaiting, Authority::Harness, value)
}

/// The question `n`; `reports` is the worker's word that it reports the taking of an answer.
fn question(n: u32, reports: bool) -> Envelope {
    let mut v = json!({"turn": 1, "kind": "needs-input", "requestId": id(n), "n": 1, "reason": "engine_stop", "title": "t",
        "blocking": true, "options": ["continue_with_prompt", "finish"], "canContinue": true, "waitS": 1800,
        "expiresAt": "2026-10-15T14:11:07Z"});
    if reports {
        v["reportsTaken"] = json!(true);
    }
    agent(n, v)
}

fn accepted(n: u32, q: u32) -> Envelope {
    harness(
        n,
        json!({"kind": "answer-accepted", "requestId": id(q), "action": "continue_with_prompt", "acceptedAt": "2026-10-15T13:42:00Z"}),
    )
}

fn taken(n: u32, q: u32) -> Envelope {
    agent(
        n,
        json!({"turn": 1, "answerTaken": {"requestId": id(q), "action": "continue_with_prompt", "takenAt": "2026-10-15T13:42:02Z"}}),
    )
}

fn received(n: u32, q: u32) -> Envelope {
    agent(
        n,
        json!({"turn": 1, "kind": "input-received", "requestId": id(q), "action": "continue_with_prompt", "textBytes": 3}),
    )
}

fn ignored(n: u32, q: u32, why: &str) -> Envelope {
    agent(
        n,
        json!({"turn": 1, "kind": "input-ignored", "requestId": id(q), "why": why}),
    )
}

fn ended(n: u32) -> Envelope {
    event(
        n,
        EventType::RunCompleted,
        Authority::Harness,
        json!({"status": "complete"}),
    )
}

fn lost(n: u32) -> Envelope {
    harness(
        n,
        json!({"kind": "session-lost", "session": 1, "decidedAt": "2026-10-15T13:52:00Z", "cause": "no-heartbeat",
               "silenceS": 600, "lostInARow": 1, "then": "restart", "nextSession": 2}),
    )
}

fn fold(events: &[Envelope]) -> Value {
    serde_json::to_value(fold_input(events)).unwrap()
}

#[test]
fn i1375_an_accepted_answer_waits_until_the_session_takes_it() {
    let v = fold(&[question(10, true)]);
    assert_eq!(v["open"]["requestId"], json!(id(10)), "open: {v}");
    assert!(v["answered"].is_null(), "{v}");

    let v = fold(&[question(10, true), accepted(11, 10)]);
    assert!(v["open"].is_null(), "an answered question is not open: {v}");
    assert_eq!(v["answered"]["requestId"], json!(id(10)), "{v}");
    assert_eq!(
        v["answered"]["answer"],
        json!({"action": "continue_with_prompt", "at": "2026-10-15T13:42:00Z", "state": "waiting"})
    );

    let v = fold(&[question(10, true), accepted(11, 10), taken(12, 10)]);
    assert_eq!(v["answered"]["answer"]["state"], "taken", "{v}");
    assert!(v["open"].is_null(), "{v}");
}

/// The service's clock and the worker's are two clocks, so the word of the accepted answer can sort before its question.
#[test]
fn i1375_the_order_of_two_clocks_changes_nothing() {
    let v = fold(&[accepted(9, 10), question(10, true)]);
    assert_eq!(v["answered"]["answer"]["state"], "waiting", "{v}");
    let v = fold(&[taken(12, 10), question(10, true), accepted(13, 10)]);
    assert_eq!(v["answered"]["answer"]["state"], "taken", "{v}");
}

#[test]
fn i1375_an_answer_no_session_took_by_the_end_of_the_run_says_so() {
    let v = fold(&[question(10, true), accepted(11, 10), ended(20)]);
    assert!(v["answered"].is_null() && v["open"].is_null(), "{v}");
    assert_eq!(v["closed"][0]["how"], "ended", "{v}");
    assert_eq!(v["closed"][0]["answer"]["state"], "not-taken", "{v}");
    // The session that asked is gone and the run goes on: the answer waits for nothing any more, because no other session knows the question.
    let v = fold(&[question(10, true), accepted(11, 10), lost(20)]);
    assert_eq!(v["closed"][0]["how"], "session-lost", "{v}");
    assert_eq!(v["closed"][0]["answer"]["state"], "not-taken", "{v}");
    // The next one writes that it took the answer and then that it does not know the question: it took nothing (issue 1519).
    let v = fold(&[
        question(10, true),
        accepted(11, 10),
        lost(20),
        taken(21, 10),
        ignored(22, 10, "unknown-request"),
    ]);
    assert_eq!(v["closed"][0]["answer"]["state"], "not-taken", "{v}");
    assert_eq!(
        v["closed"][0]["answer"]["ignored"], "unknown-request",
        "{v}"
    );
    // No session followed: the end of the run says it.
    let v = fold(&[question(10, true), accepted(11, 10), lost(20), ended(30)]);
    assert_eq!(v["closed"][0]["answer"]["state"], "not-taken", "{v}");
    // An answer the session took stays taken when the run ends.
    let v = fold(&[
        question(10, true),
        accepted(11, 10),
        taken(12, 10),
        ended(20),
    ]);
    assert_eq!(v["closed"][0]["answer"]["state"], "taken", "{v}");
}

#[test]
fn i1375_the_receipt_closes_the_question_with_a_taken_answer() {
    let v = fold(&[
        question(10, true),
        accepted(11, 10),
        taken(12, 10),
        received(13, 10),
    ]);
    assert_eq!(v["closed"][0]["how"], "answered:continue_with_prompt");
    assert_eq!(v["closed"][0]["answer"]["state"], "taken", "{v}");
    assert!(v["answered"].is_null() && v["open"].is_null(), "{v}");
    // An answer the session took and could not use keeps the reason.
    let v = fold(&[
        question(10, true),
        accepted(11, 10),
        taken(12, 10),
        ignored(13, 10, "bad-action"),
    ]);
    assert_eq!(v["answered"]["answer"]["state"], "taken", "{v}");
    assert_eq!(v["answered"]["answer"]["ignored"], "bad-action", "{v}");
}

/// Two words of one answer (a repeated accept, a second delivery) are one answer.
#[test]
fn i1375_an_answer_accepted_twice_is_one_answer() {
    let v = fold(&[
        question(10, true),
        accepted(11, 10),
        accepted(12, 10),
        taken(13, 10),
        taken(14, 10),
        received(15, 10),
    ]);
    assert_eq!(v["closed"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["closed"][0]["answer"]["state"], "taken", "{v}");
}

/// Only the service accepts an answer and only the direct agent takes one; a notice takes none.
#[test]
fn i1375_a_word_of_the_wrong_writer_changes_nothing() {
    let mut forged = accepted(11, 10);
    forged.authority = Authority::Agent;
    forged.agent_id = Some("direct".into());
    assert!(!fold(&[question(10, true), forged])["open"].is_null());
    let mut other = taken(11, 10);
    other.agent_id = Some("planner".into());
    assert!(!fold(&[question(10, true), other])["open"].is_null());
    assert!(!fold(&[question(10, true), accepted(11, 9)])["open"].is_null());
}

/// A worker of an earlier release: its question does not say that it reports the taking, and it writes no `answerTaken`. The state stays
/// `answered` whatever follows, and never claims that nobody took the answer.
#[test]
fn i1375_an_older_workers_answer_stays_answered() {
    for tail in [
        vec![],
        vec![ended(20)],
        vec![lost(20)],
        vec![received(12, 10)],
        vec![received(12, 10), ended(20)],
    ] {
        let mut events = vec![question(10, false), accepted(11, 10)];
        events.extend(tail);
        let v = fold(&events);
        let answer = if v["answered"].is_null() {
            &v["closed"][0]["answer"]
        } else {
            &v["answered"]["answer"]
        };
        assert_eq!(answer["state"], "answered", "{v}");
    }
}

/// The stream of a stage and a worker that both predate the two words: the fold is the one it was, with no `answer` anywhere.
#[test]
fn i1375_an_older_stream_folds_as_before() {
    let v = fold(&[question(10, false), received(12, 10)]);
    assert_eq!(
        v["closed"],
        json!([{"requestId": id(10), "n": 1, "reason": "engine_stop", "how": "answered:continue_with_prompt",
                "ts": "2026-10-15T13:41:12Z"}])
    );
    assert!(v.get("answered").is_none(), "{v}");
    let v = fold(&[question(10, false), ended(20)]);
    assert_eq!(v["closed"][0]["how"], "ended");
    assert!(v["closed"][0].get("answer").is_none(), "{v}");
}

/// The golden files of the two events (`fixtures/direct-input/`): each reads into its type, writes back the same JSON and names no text; with
/// the question's golden file they fold to a taken answer.
#[test]
fn i1375_the_golden_events_round_trip_and_fold() {
    use harness_protocol::direct_input::{AnswerAcceptedPayload, AnswerTakenPayload};
    let read = |name: &str| -> Envelope {
        let path = format!(
            "{}/../../fixtures/direct-input/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        let e: Envelope = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        harness_protocol::envelope::validate(&e).unwrap();
        e
    };
    let value = |e: &Envelope| match &e.payload {
        Payload::Inline { value } => value.clone(),
        Payload::ClaimCheck { .. } => panic!("inline"),
    };
    let (asked, accepted, taken) = (
        read("needs-input-engine-stop.json"),
        read("answer-accepted.json"),
        read("answer-taken.json"),
    );
    let a: AnswerAcceptedPayload = serde_json::from_value(value(&accepted)).unwrap();
    assert_eq!(serde_json::to_value(&a).unwrap(), value(&accepted));
    let t: AnswerTakenPayload = serde_json::from_value(value(&taken)).unwrap();
    assert_eq!(serde_json::to_value(&t).unwrap(), value(&taken));
    let v = fold(&[asked, accepted, taken]);
    assert_eq!(v["answered"]["answer"]["state"], "taken", "{v}");
}

/// What follows a lost session is part of how its question closed: the service's word says it, a later word or a later start corrects it, and
/// a run that is over has nothing that follows.
#[test]
fn i1375_a_question_of_a_lost_session_says_what_follows() {
    let word = |n: u32, session: u32, then: &str| {
        harness(
            n,
            json!({"kind": "session-lost", "session": session, "decidedAt": "2026-10-15T13:52:00Z", "cause": "no-heartbeat",
                   "silenceS": 600, "lostInARow": 1, "then": then}),
        )
    };
    let start = |n: u32, session: u32| {
        event(
            n,
            EventType::TurnStarted,
            Authority::Agent,
            json!({"turn": 1, "session": session}),
        )
    };
    for (tail, then) in [
        (vec![word(20, 1, "restart")], json!("restart")),
        (vec![word(20, 1, "end")], json!("end")),
        // The session that followed was lost too, and none follows it.
        (
            vec![word(20, 1, "restart"), word(30, 2, "end")],
            json!("end"),
        ),
        // The one repair attempt starts after the word that the run ends.
        (vec![word(20, 1, "end"), start(30, 2)], json!("restart")),
        // Only the start of the next session is known.
        (vec![start(20, 2)], json!("restart")),
        (vec![word(20, 1, "restart"), ended(30)], Value::Null),
    ] {
        let mut events = vec![question(10, true), accepted(11, 10)];
        events.extend(tail);
        let v = fold(&events);
        assert_eq!(v["closed"][0]["how"], "session-lost", "{v}");
        assert_eq!(v["closed"][0]["then"], then, "{v}");
    }
}

/// The session after a lost one ended the run: nobody asks again, also while a later session makes only the test report.
#[test]
fn i1375_no_session_asks_again_once_a_later_session_ended_the_run() {
    let start = |n: u32, session: u32| {
        event(
            n,
            EventType::TurnStarted,
            Authority::Agent,
            json!({"turn": 1, "session": session}),
        )
    };
    let finished = |n: u32, reason: &str, then: &str| {
        harness(
            n,
            json!({"kind": "session-ended", "session": 2, "decidedAt": "2026-10-15T14:52:00Z", "reason": reason, "then": then}),
        )
    };
    for (tail, then) in [
        (vec![finished(30, "engine-stop", "end")], "end"),
        (
            vec![finished(30, "engine-stop", "restart"), start(31, 3)],
            "end",
        ),
        (
            vec![finished(30, "time-limit", "restart"), start(31, 3)],
            "restart",
        ),
    ] {
        let mut events = vec![question(10, true), accepted(11, 10), lost(20), start(21, 2)];
        events.extend(tail);
        let v = fold(&events);
        assert_eq!(v["closed"][0]["how"], "session-lost", "{v}");
        assert_eq!(v["closed"][0]["then"], then, "{v}");
    }
}

/// The one rule on what follows a session, which refuses a message (issue 1507) and an answer alike.
#[test]
fn i1375_the_newest_word_on_a_session_says_what_follows() {
    use harness_protocol::direct_input::{Follows, SessionWord};
    let word = |kind: &str, session: u32, reason: &str, then: &str| json!({"kind": kind, "session": session, "reason": reason, "then": then});
    let ended = |n, reason, then| word("session-ended", n, reason, then);
    let lost = |n, then| word("session-lost", n, "", then);
    let repair = |n| word("secret-repair", n, "", "");
    for (words, at, follows) in [
        (vec![], 1, None),
        (
            vec![ended(1, "time-limit", "restart")],
            1,
            Some(Follows::Session),
        ),
        (vec![ended(1, "time-limit", "restart")], 2, None),
        (vec![ended(1, "engine-stop", "end")], 1, Some(Follows::End)),
        (
            vec![ended(1, "engine-stop", "end"), repair(2)],
            1,
            Some(Follows::Session),
        ),
        // The repair session runs: nothing is said about what follows it.
        (vec![ended(1, "engine-stop", "end"), repair(2)], 2, None),
        (
            vec![ended(1, "engine-stop", "restart")],
            1,
            Some(Follows::Report),
        ),
        (
            vec![ended(1, "engine-stop", "restart")],
            2,
            Some(Follows::Report),
        ),
        (
            vec![ended(1, "engine-stop", "restart"), lost(2, "restart")],
            3,
            Some(Follows::Report),
        ),
        (
            vec![
                ended(1, "engine-stop", "restart"),
                ended(2, "test-report", "end"),
            ],
            2,
            Some(Follows::End),
        ),
        // A word on an earlier session that is read late changes nothing.
        (
            vec![lost(2, "end"), ended(1, "time-limit", "restart")],
            2,
            Some(Follows::End),
        ),
    ] {
        let events: Vec<Envelope> = (30..).zip(words).map(|(n, v)| harness(n, v)).collect();
        assert_eq!(SessionWord::of(&events).after(at), follows, "{events:?}");
    }
}

/// No session asks again after a lost one once the user's cancel is recorded, or once the service could not start the repair session for the
/// run's older worker: the run ends.
#[test]
fn i1375_a_cancel_or_an_unstarted_repair_leaves_no_session_to_ask_again() {
    use harness_protocol::direct_input::{Follows, SessionWord};
    let cancel = |n: u32| {
        harness(
            n,
            json!({"kind": "cancel-recorded", "requestedAt": "2026-10-15T13:53:00Z"}),
        )
    };
    let end = |n: u32| {
        harness(
            n,
            json!({"kind": "session-lost", "session": 1, "then": "end"}),
        )
    };
    let session = |n: u32, kind: &str| harness(n, json!({"kind": kind, "session": 2, "text": "t"}));
    for tail in [
        vec![lost(20), cancel(21)],
        vec![cancel(19), lost(20)],
        vec![
            end(20),
            session(21, "secret-repair"),
            session(22, "older-worker"),
        ],
    ] {
        assert_eq!(
            SessionWord::of(&tail).after(1),
            Some(Follows::End),
            "{tail:?}"
        );
        let mut events = vec![question(10, true), accepted(11, 10)];
        events.extend(tail);
        let v = fold(&events);
        assert_eq!(v["closed"][0]["then"], "end", "{v}");
    }
    // A cancel says nothing about a session that still runs: it may take an answer.
    assert_eq!(SessionWord::of(&[cancel(20)]).after(1), None);
    assert_eq!(SessionWord::of(&[lost(20), cancel(21)]).after(2), None);
}

/// The question closed because its answer was used, and the log holds no other word that a session took it: the answer is taken, also once
/// the run is over.
#[test]
fn i1375_a_used_answer_is_taken_whatever_the_log_lacks() {
    let finished = agent(
        12,
        json!({"turn": 1, "kind": "input-closed", "requestId": id(10), "how": "finish", "waitedS": 60}),
    );
    for tail in [vec![], vec![ended(20)]] {
        let mut events = vec![question(10, true), accepted(11, 10), finished.clone()];
        events.extend(tail);
        let v = fold(&events);
        assert_eq!(v["closed"][0]["how"], "finish", "{v}");
        assert_eq!(v["closed"][0]["answer"]["state"], "taken", "{v}");
    }
}

/// The user stopped the run: nothing follows, so the report session that was announced is no reason to say that a report is made.
#[test]
fn i1375_a_cancel_ends_a_run_that_was_to_make_its_report() {
    use harness_protocol::direct_input::{Follows, SessionWord};
    let words = [
        harness(
            20,
            json!({"kind": "session-ended", "session": 1, "reason": "engine-stop", "then": "restart", "nextSession": 2}),
        ),
        harness(
            21,
            json!({"kind": "cancel-recorded", "requestedAt": "2026-10-15T13:53:00Z"}),
        ),
    ];
    assert_eq!(SessionWord::of(&words[..1]).after(1), Some(Follows::Report));
    assert_eq!(SessionWord::of(&words).after(1), Some(Follows::End));
}

/// Issue 1519: the only session that got the answer did not ask its question, or had closed it: no session took it. A worker of an earlier release
/// writes that it took the answer before it says so.
#[test]
fn i1519_an_answer_that_only_an_unknown_request_tells_of_was_not_taken() {
    for wrote_taken in [false, true] {
        for over in [false, true] {
            let mut events = vec![question(10, true), accepted(11, 10), lost(20)];
            if wrote_taken {
                events.push(taken(21, 10));
            }
            events.push(ignored(22, 10, "unknown-request"));
            if over {
                events.push(ended(30));
            }
            let v = fold(&events);
            let answer = &v["closed"][0]["answer"];
            assert_eq!(answer["state"], "not-taken", "{wrote_taken} {over}: {v}");
            assert_eq!(answer["ignored"], "unknown-request", "{v}");
        }
    }
    // Its question is still open in the log.
    let v = fold(&[
        question(10, true),
        accepted(11, 10),
        ignored(12, 10, "unknown-request"),
    ]);
    assert_eq!(v["answered"]["answer"]["state"], "not-taken", "{v}");
}

/// Issue 1519: any other word of a session says more than `unknown-request`, whichever comes first.
#[test]
fn i1519_another_word_of_a_session_wins_over_an_unknown_request() {
    for order in [[12, 13], [13, 12]] {
        let v = fold(&[
            question(10, true),
            accepted(11, 10),
            ignored(order[0], 10, "unknown-request"),
            ignored(order[1], 10, "bad-model"),
        ]);
        let answer = &v["answered"]["answer"];
        assert_eq!(answer["state"], "taken", "{order:?}: {v}");
        assert_eq!(answer["ignored"], "bad-model", "{order:?}: {v}");
        let v = fold(&[
            question(10, true),
            accepted(11, 10),
            ignored(order[0], 10, "unknown-request"),
            received(order[1], 10),
        ]);
        let answer = &v["closed"][0]["answer"];
        assert_eq!(answer["state"], "taken", "{order:?}: {v}");
        assert!(answer["ignored"].is_null(), "{order:?}: {v}");
    }
}
