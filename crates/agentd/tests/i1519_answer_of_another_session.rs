//! Issue 1519, point 1: after a session reached its time limit, an answer that was queued for its question goes to the next session. That session
//! did not ask the question, so it takes no answer to it: it writes no `answerTaken` and says at once, and not at the end of its first stage,
//! that the answer was not used.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::direct_support;

use agentd::config::Config;
use agentd::events::{EventRecorder, TurnControls};
use direct_support::{Answer, Direct, Opts};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::{InstructAction, InstructOrigin};
use harness_protocol::direct_input::{AnswerState, fold_input};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};
use std::time::Duration;

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
/// The question of the session before.
const EARLIER: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
const SAID: &str = "poll the log file instead";

fn instruct(id: &str) -> PendingControl {
    PendingControl::Instruct {
        request_id: id.to_string(),
        action: InstructAction::ContinueWithPrompt,
        text: Some(SAID.to_string()),
        model: None,
        origin: InstructOrigin::User,
    }
}

fn question(id: &str) -> Value {
    json!({"turn": 1, "kind": "needs-input", "blocking": true, "requestId": id, "n": 1, "reason": "no_changes", "text": "q",
           "title": "t", "evidence": {"attempts": 1, "toolCalls": 0, "filesChanged": 0, "runS": 1, "sessions": 1},
           "options": ["continue_with_prompt", "finish"], "waitS": 600, "expiresAt": "2026-12-19T01:00:00Z", "reportsTaken": true})
}

fn value(e: &Envelope) -> &Value {
    match &e.payload {
        Payload::Inline { value } => value,
        Payload::ClaimCheck { .. } => panic!("inline"),
    }
}

fn event(id: &str, t: EventType, authority: Authority, v: Value) -> Envelope {
    let agent = (authority == Authority::Agent).then_some("direct");
    serde_json::from_value(json!({"schemaVersion": 1, "eventId": id, "runId": RUN, "agentId": agent, "seq": 1,
        "ts": "2026-10-15T13:41:07Z", "type": t, "authority": authority, "payload": {"kind": "inline", "value": v}}))
    .unwrap()
}

#[test]
fn i1519_a_session_takes_no_answer_to_a_question_it_did_not_ask() {
    let rec = EventRecorder::new(RUN, "direct");
    let (controls, _cancel) = TurnControls::new();
    controls.follow_reminted(&rec);
    let mut rx = controls.take_instructions().unwrap();
    // This session has a question of its own, which the answer does not name.
    let own = rec.record_urgent_minted(EventType::TurnProgress, question);
    rec.drain();
    let report = controls.deliver(&[instruct(EARLIER)]);
    let events = rec.drain();
    assert_eq!(events.len(), 1, "{events:?}");
    let v = value(&events[0]);
    assert!(v.get("answerTaken").is_none(), "it was not taken: {v}");
    assert_eq!(
        (&v["kind"], &v["requestId"], &v["why"]),
        (
            &json!("input-ignored"),
            &json!(EARLIER),
            &json!("unknown-request")
        )
    );
    let text = v["text"].as_str().unwrap();
    assert!(text.contains("was not used"), "{text}");
    assert!(!v.to_string().contains(SAID), "{v}");
    assert_eq!((report.instructions, report.dropped), (0, 0));
    assert!(rx.try_recv().is_err(), "the driver is not asked about it");
    // The answer to its own question is taken as before.
    controls.deliver(&[instruct(&own)]);
    assert_eq!(rx.try_recv().unwrap().request_id, own);
    let events = rec.drain();
    assert_eq!(value(&events[0])["answerTaken"]["requestId"], own);
}

/// What a reader makes of the run's events from that moment on.
#[test]
fn i1519_the_fold_says_that_the_answer_was_not_used() {
    let rec = EventRecorder::new(RUN, "direct");
    let (controls, _cancel) = TurnControls::new();
    controls.follow_reminted(&rec);
    let _rx = controls.take_instructions().unwrap();
    let id = |n: u32| format!("01M5A2R7K3C9XJ4D8E6FQ0WT{n:02}");
    let harness = |n, v| event(&id(n), EventType::RunWaiting, Authority::Harness, v);
    let mut events = vec![
        event(
            EARLIER,
            EventType::TurnProgress,
            Authority::Agent,
            question(EARLIER),
        ),
        harness(
            31,
            json!({"kind": "answer-accepted", "requestId": EARLIER, "action": "continue_with_prompt", "acceptedAt": "2026-10-15T13:42:00Z"}),
        ),
        harness(
            32,
            json!({"kind": "session-ended", "session": 1, "reason": "time-limit", "then": "restart", "nextSession": 2, "endedAt": "2026-10-15T13:43:00Z"}),
        ),
        event(
            &id(33),
            EventType::TurnStarted,
            Authority::Agent,
            json!({"turn": 1, "engine": "cline", "session": 2}),
        ),
    ];
    let before = fold_input(&events);
    assert_eq!(
        before.closed[0].answer.as_ref().unwrap().state,
        AnswerState::NotTaken
    );
    controls.deliver(&[instruct(EARLIER)]);
    events.extend(rec.drain());
    let fold = fold_input(&events);
    let answer = fold.closed[0].answer.as_ref().unwrap();
    assert_eq!(
        answer.ignored.as_deref(),
        Some("unknown-request"),
        "{answer:?}"
    );
}

/// The whole worker: an answer of the session before comes while the first stage works, and then this session asks a question of its own.
#[tokio::test(flavor = "multi_thread")]
async fn i1519_a_run_says_once_that_an_answer_of_the_session_before_was_not_used() {
    let d = Direct::start(Opts {
        scenario: "gave_up_then_done",
        input_wait_s: Some(30),
        edit_cfg: Some(Box::new(|c: &mut Config| {
            c.direct.provider_retries = 3;
            c.direct.engine_stop_resumes = 1;
            c.direct.provider_retry_pause = Duration::from_millis(10);
            c.direct.input_margin = Duration::ZERO;
            c.direct.input_min_window = Duration::from_secs(1);
        })),
        ..Opts::default()
    })
    .await;
    // The id the first answer names is the one of an event that is no question of this session.
    d.aws.instruct_after_event(
        |e| e.event_type == EventType::TurnStarted,
        "",
        Answer::new(InstructAction::Finish),
    );
    d.aws.instruct_on(
        "needs-input",
        Answer::new(InstructAction::ContinueWithPrompt).text(SAID),
    );
    d.invoke().await;
    d.wait_healthy().await;
    let events = d.aws.events();
    let of = |f: &dyn Fn(&Value) -> bool| {
        let found = events.iter().map(|(_, v)| v).filter(|v| f(v));
        found.cloned().collect::<Vec<_>>()
    };
    let ignored = of(&|v| v["kind"] == "input-ignored");
    let asked = of(&|v| v["kind"] == "needs-input");
    let taken = of(&|v| v.get("answerTaken").is_some());
    assert_eq!(
        (ignored.len(), asked.len(), taken.len()),
        (1, 1, 1),
        "{events:?}"
    );
    assert_eq!(ignored[0]["why"], "unknown-request");
    assert_ne!(ignored[0]["requestId"], asked[0]["requestId"]);
    assert_eq!(taken[0]["answerTaken"]["requestId"], asked[0]["requestId"]);
}
