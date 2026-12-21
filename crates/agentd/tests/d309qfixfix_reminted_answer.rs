//! Issue 309: an answer to a question worker-api re-minted on its success path reaches the window that waits on the id agentd made the
//! question with. worker-api stores such a batch (it holds a stored event, so it is not refused) and names, in its 200 answer of
//! `/internal/events`, the id each re-minted event is stored under (the member `reminted` of `EventsBatchResponse`, protocol 1.91.0). agentd reads it,
//! records each pair as a re-mint of its own, and `TurnControls::follow_reminted` then delivers an answer to the stored id under the id
//! the window opened with, so `Window::offer` takes it. A stand-in of worker-api's route serves the HTTP sink (no AWS).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use crate::common::{CANARY_NONCE, creds};
use agentd::creds::{CredStore, HttpRefresher, RefreshContext};
use agentd::direct::input::{Ask, InputPolicy, RunInputState, Verdict, Window};
use agentd::events::{EventRecorder, HttpEventSink, TurnControls, spawn_flusher_with};
use agentd::logging::MemoryLog;
use agentd::time::{SystemClock, format_rfc3339, now_unix};
use axum::Router;
use axum::routing::post;
use harness_protocol::api::internal::{EventsBatchRequest, PendingControl};
use harness_protocol::direct::{InstructAction, InstructOrigin, NeedsInputReason};
use harness_protocol::envelope::EventType;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

const RUN: &str = "01M9EYJH50ERGRKMC35MXKNVPQ";
/// The id the stand-in stores the question under: the shard had moved past the id agentd gave it.
const STORED: &str = "01MA61YQZ400000000DQ9GC1VG";

/// What the stand-in of worker-api saw.
#[derive(Default)]
struct Plane {
    /// The ids of each post, in order.
    posts: Mutex<Vec<Vec<String>>>,
    /// The answer to the question went out (on a post after the one that stored the question, once).
    answer_sent: Mutex<bool>,
}

/// worker-api's `/internal/events` as it answers a batch whose question it re-minted on its success path: 200, the typed members, and
/// `reminted` naming the stored id of the question. A later post carries the person's answer, which names the id the run's events show.
fn answer(plane: &Plane, body: &str) -> String {
    let batch: EventsBatchRequest = serde_json::from_str(body).unwrap();
    let ids: Vec<String> = batch.events.iter().map(|e| e.event_id.clone()).collect();
    let first = {
        let mut posts = plane.posts.lock().unwrap();
        posts.push(ids.clone());
        !ids.is_empty() && posts.iter().flatten().count() == ids.len()
    };
    let mut out = json!({"accepted": ids.len(), "pending": []});
    if first {
        // The question is the first event of the first post that held events.
        out["reminted"] = json!({ids[0].clone(): STORED});
    } else {
        let mut sent = plane.answer_sent.lock().unwrap();
        if !*sent && batch.take_controls != Some(false) {
            *sent = true;
            out["pending"] = serde_json::to_value(vec![PendingControl::Instruct {
                request_id: STORED.into(),
                action: InstructAction::Finish,
                text: None,
                model: None,
                origin: InstructOrigin::User,
            }])
            .unwrap();
        }
    }
    out.to_string()
}

/// Serves `events` as `/live/internal/events`; the base URL of the stage.
fn serve(events: impl Fn(String) -> String + Clone + Send + Sync + 'static) -> String {
    let app = Router::new().route(
        "/live/internal/events",
        post(move |body: String| {
            let events = events.clone();
            async move { events(body) }
        }),
    );
    let listener = common::reachable_tokio_listener();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/live")
}

async fn sink(base: &str) -> HttpEventSink {
    let store = CredStore::new(Arc::new(HttpRefresher::new()), Arc::new(SystemClock));
    let ctx = RefreshContext {
        run_id: RUN.into(),
        agent_id: "direct".into(),
        runtime_session_id: format!("{RUN}-direct-session-0000000000000001"),
        internal_api_url: base.into(),
        region: "us-west-2".into(),
    };
    store
        .install(
            ctx,
            creds(&format_rfc3339(now_unix() + 3600)),
            CANARY_NONCE.into(),
        )
        .await;
    HttpEventSink::new(store, base.into(), "us-west-2".into())
}

fn ask() -> Ask {
    Ask {
        reason: NeedsInputReason::NoChanges,
        options: vec![InstructAction::Finish],
        models: vec![],
        can_continue: false,
        window: Duration::from_secs(600),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn d309qfixfix_an_answer_to_a_question_worker_api_re_minted_reaches_the_open_window() {
    let plane = Arc::new(Plane::default());
    let p = plane.clone();
    let base = serve(move |body| answer(&p, &body));
    let rec = EventRecorder::new(RUN, "direct");
    let (controls, _) = TurnControls::new();
    controls.follow_reminted(&rec);
    let mut rx = controls.take_instructions().unwrap();
    // The driver records the question and opens its window under the id agentd made.
    let asked = rec.record_urgent_minted(EventType::TurnProgress, |id| {
        json!({"kind": "needs-input", "blocking": true, "requestId": id, "n": 1, "reason": "no_changes"})
    });
    let mut window = Window::open(
        &asked,
        &ask(),
        &RunInputState::default(),
        &InputPolicy::default(),
        Instant::now(),
    );
    let log = MemoryLog::new();
    let flusher = spawn_flusher_with(
        rec.clone(),
        Arc::new(sink(&base).await),
        Duration::from_millis(20),
        Duration::from_secs(600),
        1,
        log.clone(),
        controls.clone(),
    );
    let got = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await;
    flusher.stop().await;
    let posts = plane.posts.lock().unwrap().clone();
    assert_eq!(
        posts.iter().flatten().next(),
        Some(&asked),
        "the question was posted under the id agentd made: {posts:?}"
    );
    let ins = got
        .unwrap_or_else(|_| panic!("no answer reached the driver: {:?}", log.lines()))
        .unwrap();
    assert_eq!(
        ins.request_id, asked,
        "the answer named the stored id; the window waits on the id agentd made"
    );
    assert!(
        matches!(window.offer(&ins, Instant::now()), Verdict::Accept(_)),
        "the open window takes the answer"
    );
    assert_eq!(rec.reminted_from(STORED).as_deref(), Some(asked.as_str()));
}

#[tokio::test(flavor = "multi_thread")]
async fn d309qfixfix_an_answer_member_that_is_no_map_of_ids_changes_nothing() {
    // An answer whose `reminted` is not an object of ids is read as before: its typed members count, and nothing is mapped.
    for odd in [json!("x"), json!([1, 2]), json!({"a": 3}), Value::Null] {
        let base = serve(move |_| {
            json!({"accepted": 1, "pending": [], "reminted": odd.clone()}).to_string()
        });
        let rec = EventRecorder::new(RUN, "direct");
        rec.record(EventType::TurnProgress, json!({"kind": "message", "i": 1}));
        let (controls, _) = TurnControls::new();
        controls.follow_reminted(&rec);
        let log = MemoryLog::new();
        let flusher = spawn_flusher_with(
            rec.clone(),
            Arc::new(sink(&base).await),
            Duration::from_millis(20),
            Duration::from_secs(600),
            1,
            log.clone(),
            controls.clone(),
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
        flusher.stop().await;
        assert!(rec.drain().is_empty(), "posted once: {:?}", log.lines());
        assert_eq!(rec.reminted_from("a"), None);
        assert!(
            !log.lines().iter().any(|l| l.contains("events post failed")),
            "{:?}",
            log.lines()
        );
    }
}

/// The question as worker-api stores it after the re-mint: its event id and its `requestId` are the stored id.
fn stored_question(rec: &EventRecorder, asked: &str) -> harness_protocol::envelope::Envelope {
    let mut q = rec
        .drain()
        .into_iter()
        .find(|e| e.event_id == asked)
        .expect("the question");
    q.event_id = STORED.into();
    if let harness_protocol::envelope::Payload::Inline { value } = &mut q.payload {
        value["requestId"] = json!(STORED);
    }
    q
}

#[tokio::test]
async fn d309qfixfix_the_acknowledgement_of_a_re_minted_question_names_its_stored_id() {
    // The window answers under the id it opened with; the stored question names the stored id. The events that say the question was
    // answered or closed name the stored id too, or the run's fold keeps the question open after the answer.
    let rec = EventRecorder::new(RUN, "direct");
    let asked = rec.record_urgent_minted(EventType::TurnProgress, |id| {
        json!({"turn": 1, "kind": "needs-input", "blocking": true, "requestId": id, "n": 1, "reason": "no_changes", "text": "q",
               "options": ["finish"], "windowS": 600, "expiresAt": "2026-12-19T01:00:00Z"})
    });
    let question = stored_question(&rec, &asked);
    rec.note_reminted(&asked, STORED);
    let accepted = agentd::direct::input::Accepted {
        action: InstructAction::ContinueWithPrompt,
        text: Some("go on".into()),
        model: None,
        origin: InstructOrigin::User,
    };
    rec.record(
        EventType::TurnProgress,
        agentd::direct::waiting::received_event(&accepted, &asked, 3, &[], "Cline"),
    );
    rec.record(
        EventType::TurnProgress,
        agentd::direct::waiting::closed_event(&asked, "expired", 3),
    );
    let mut events = vec![question];
    events.extend(rec.drain());
    for e in &events[1..] {
        let harness_protocol::envelope::Payload::Inline { value } = &e.payload else {
            unreachable!()
        };
        assert_eq!(value["requestId"], json!(STORED), "{value}");
    }
    let fold = harness_protocol::direct_input::fold_input(events.iter());
    assert!(
        fold.open.is_none(),
        "the answered question is still open: {fold:?}"
    );
}

#[tokio::test]
async fn d309qfixfix_a_request_id_that_is_no_re_minted_id_is_written_as_it_was() {
    let rec = EventRecorder::new(RUN, "direct");
    rec.note_reminted("01M9EYJH50ERGRKMC35MXKNVAA", STORED);
    rec.record(
        EventType::TurnProgress,
        json!({"kind": "input-ignored", "requestId": "01M9EYJH50ERGRKMC35MXKNVBB"}),
    );
    let e = rec.drain();
    let harness_protocol::envelope::Payload::Inline { value } = &e[0].payload else {
        unreachable!()
    };
    assert_eq!(value["requestId"], json!("01M9EYJH50ERGRKMC35MXKNVBB"));
}
