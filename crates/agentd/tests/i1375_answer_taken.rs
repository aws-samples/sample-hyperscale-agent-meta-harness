//! Issue 1375, point 1: the worker writes one event when it takes an answer (an `Instruct` control) from the queue: the question's request
//! id, the time and which kind of answer it was, never its text. An answer the worker could not hand to its driver is not taken and writes
//! nothing, and the question says that its worker reports the taking (`reportsTaken`), so a reader can tell a worker of an earlier release.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::direct_support;

use agentd::config::Config;
use agentd::events::{EventRecorder, INSTRUCTION_CHANNEL_CAPACITY, TurnControls};
use direct_support::{Answer, Direct, Opts};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::common::is_utc_timestamp;
use harness_protocol::direct::{InstructAction, InstructOrigin};
use harness_protocol::envelope::{Envelope, EventType, Payload};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
const REQ: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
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

fn value(e: &Envelope) -> &Value {
    match &e.payload {
        Payload::Inline { value } => value,
        Payload::ClaimCheck { .. } => panic!("inline"),
    }
}

/// The session asks the question `id`; its event has been posted. Issue 1519: an answer to a question the session did not ask is not taken.
fn asks(rec: &Arc<EventRecorder>, id: &str) {
    let question = json!({"turn": 1, "kind": "needs-input", "blocking": true, "requestId": id});
    rec.record_urgent_with_id(EventType::TurnProgress, id, question);
    rec.drain();
}

/// The `answerTaken` members among the events a recorder holds.
fn taken(rec: &Arc<EventRecorder>) -> Vec<Value> {
    rec.drain()
        .iter()
        .filter(|e| e.event_type == EventType::TurnProgress)
        .filter_map(|e| value(e).get("answerTaken").cloned())
        .collect()
}

#[test]
fn i1375_the_worker_says_once_that_it_took_an_answer_and_never_what_it_says() {
    let rec = EventRecorder::new(RUN, "direct");
    let (controls, _cancel) = TurnControls::new();
    controls.follow_reminted(&rec);
    let mut rx = controls.take_instructions().unwrap();
    asks(&rec, REQ);
    let report = controls.deliver(&[instruct(REQ)]);
    assert_eq!((report.instructions, report.dropped), (1, 0));
    assert_eq!(rx.try_recv().unwrap().text.as_deref(), Some(SAID));
    let events = rec.drain();
    assert_eq!(events.len(), 1, "one event for one answer: {events:?}");
    let v = value(&events[0]);
    assert_eq!(events[0].event_type, EventType::TurnProgress);
    assert_eq!(v["answerTaken"]["requestId"], REQ);
    assert_eq!(v["answerTaken"]["action"], "continue_with_prompt");
    assert!(
        is_utc_timestamp(v["answerTaken"]["takenAt"].as_str().unwrap()),
        "{v}"
    );
    assert_eq!(v["answerTaken"].as_object().unwrap().len(), 3, "{v}");
    assert!(!v.to_string().contains(SAID), "{v}");
    // An older `ham` shows an event of a kind it does not know as a raw block, and ignores a progress event without one.
    assert!(v.get("kind").is_none() && v.get("text").is_none(), "{v}");
}

/// The control names the id the question is stored under; the driver's window waits on the id it was made with. The event names
/// the stored one, the id every reader knows.
#[test]
fn i1375_the_event_names_the_id_the_question_is_stored_under() {
    const STORED: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT9Z";
    let rec = EventRecorder::new(RUN, "direct");
    asks(&rec, REQ);
    rec.note_reminted(REQ, STORED);
    let (controls, _cancel) = TurnControls::new();
    controls.follow_reminted(&rec);
    let mut rx = controls.take_instructions().unwrap();
    controls.deliver(&[instruct(STORED)]);
    assert_eq!(rx.try_recv().unwrap().request_id, REQ);
    let t = taken(&rec);
    assert_eq!(t.len(), 1, "{t:?}");
    assert_eq!(t[0]["requestId"], STORED);
}

#[test]
fn i1375_an_answer_the_driver_never_got_is_not_taken() {
    let rec = EventRecorder::new(RUN, "direct");
    let (controls, _cancel) = TurnControls::new();
    controls.follow_reminted(&rec);
    let rx = controls.take_instructions().unwrap();
    let full: Vec<PendingControl> = (0..=INSTRUCTION_CHANNEL_CAPACITY)
        .map(|n| {
            let id = format!("01M5A2R7K3C9XJ4D8E6FQ{n:05}");
            asks(&rec, &id);
            instruct(&id)
        })
        .collect();
    let report = controls.deliver(&full);
    assert_eq!(report.dropped, 1);
    assert_eq!(
        taken(&rec).len(),
        INSTRUCTION_CHANNEL_CAPACITY,
        "one event for each answer the driver was handed"
    );
    drop(rx);
    asks(&rec, REQ);
    controls.deliver(&[instruct(REQ)]);
    assert!(taken(&rec).is_empty(), "the driver is gone");
    // A cancel and a control of another kind are no answer.
    controls.deliver(&[PendingControl::Cancel]);
    assert!(taken(&rec).is_empty());
}

fn opts() -> Opts {
    Opts {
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
    }
}

/// The whole worker: the question says that its worker reports the taking, and the event stands between the question and its receipt.
#[tokio::test(flavor = "multi_thread")]
async fn i1375_a_run_reports_the_answer_it_took() {
    let d = Direct::start(opts()).await;
    d.aws.instruct_on(
        "needs-input",
        Answer::new(InstructAction::ContinueWithPrompt).text(SAID),
    );
    d.invoke().await;
    d.wait_healthy().await;
    let events = d.aws.events();
    let at = |f: &dyn Fn(&Value) -> bool| {
        let found: Vec<usize> = events
            .iter()
            .enumerate()
            .filter(|(_, (_, v))| f(v))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(found.len(), 1, "{events:?}");
        found[0]
    };
    let asked = at(&|v| v["kind"] == "needs-input");
    let took = at(&|v| v.get("answerTaken").is_some());
    let received = at(&|v| v["kind"] == "input-received");
    assert!(asked < took && took < received, "{asked} {took} {received}");
    assert_eq!(events[asked].1["reportsTaken"], json!(true));
    assert_eq!(
        events[took].1["answerTaken"]["requestId"],
        events[asked].1["requestId"]
    );
    assert!(!events[took].1.to_string().contains(SAID));
}

/// The whole worker: the text of an answer is in no event, not in the run's summary and in no line of the worker's log.
#[tokio::test(flavor = "multi_thread")]
async fn i1375_no_event_summary_or_log_holds_the_text_of_an_answer() {
    let d = Direct::start(opts()).await;
    d.aws.instruct_on(
        "needs-input",
        Answer::new(InstructAction::ContinueWithPrompt).text(SAID),
    );
    d.invoke().await;
    d.wait_healthy().await;
    let events = d.aws.envelopes();
    assert!(
        events.iter().any(|e| value(e).get("answerTaken").is_some()),
        "TRIGGER ABSENT: the worker took no answer"
    );
    for e in &events {
        assert!(!serde_json::to_string(e).unwrap().contains(SAID), "{e:?}");
    }
    let summary = serde_json::to_string(&d.summary()).unwrap();
    assert!(!summary.contains(SAID), "{summary}");
    for line in d.log.lines() {
        assert!(!line.contains(SAID), "{line}");
    }
}
