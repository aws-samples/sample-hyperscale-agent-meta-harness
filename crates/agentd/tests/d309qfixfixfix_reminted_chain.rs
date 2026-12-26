//! Issue 309: the re-mint map of agentd's recorder holds one entry per id an event was first made with.
//!
//! The chain case: worker-api refuses a question A (409 `event-behind-shard`), agentd re-mints it to B and posts again, and worker-api
//! stores B on its success path under C and names `{B: C}` in its answer (the member `reminted`). An answer to C then reaches the window
//! that opened with A, and the events that acknowledge or close the question name C, the id it is stored under, so `fold_input` closes it.
//! An answer that carries the map and an `Instruct` for the stored id together is mapped too: the map is noted before the answer's controls
//! are delivered. The map is the typed member `EventsBatchResponse::reminted` of the answer, the one wire type worker-api writes and agentd
//! reads. Stand-in sinks and a stand-in of worker-api's route (no AWS).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use crate::common::{CANARY_NONCE, creds};
use agentd::BoxFuture;
use agentd::creds::{CredStore, HttpRefresher, RefreshContext};
use agentd::direct::input::{Accepted, Ask, InputPolicy, RunInputState, Verdict, Window};
use agentd::events::{
    BEHIND_SHARD_POST_ERROR, EventRecorder, EventSink, HttpEventSink, TurnControls, spawn_flusher,
    spawn_flusher_with,
};
use agentd::logging::MemoryLog;
use agentd::time::{SystemClock, format_rfc3339, now_unix};
use axum::Router;
use axum::routing::post;
use harness_protocol::api::internal::{
    EventsBatchRequest, EventsBatchResponse, HeartbeatRequest, PendingControl,
};
use harness_protocol::direct::{InstructAction, InstructOrigin, NeedsInputReason};
use harness_protocol::envelope::{Envelope, EventType, Payload};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

const RUN: &str = "01M9EYJH50ERGRKMC35MXKNVPR";
/// The id worker-api stores the re-minted question under (C).
const STORED: &str = "01MA61YQZ400000000DQ9GC1VH";
/// The shard's newest stored id the heartbeat names: older than any id this session makes, so the seed changes nothing.
const TAIL: &str = "01M9EYJH50ERGRKMC35MXKNVAA";
/// Recorders per chain: a `HashMap` iterates in an order of its own per map, so a lookup that depends on that order is caught.
const CHAINS: usize = 32;

/// worker-api in the chain case: the first post is refused 409 `event-behind-shard` (nothing stored); the post again (agentd's re-mint
/// B) is stored, its first event under [`STORED`], and the answer names `{B: STORED}`.
#[derive(Default)]
struct Chain {
    posts: Mutex<Vec<Vec<Envelope>>>,
}

impl Chain {
    /// The id agentd re-minted the question to (B): the first event of the post again.
    fn b(&self) -> String {
        self.posts.lock().unwrap()[1][0].event_id.clone()
    }

    /// The question as worker-api stored it: event id and `requestId` C.
    fn stored_question(&self) -> Envelope {
        let mut q = self.posts.lock().unwrap()[1][0].clone();
        q.event_id = STORED.into();
        if let Payload::Inline { value } = &mut q.payload {
            value["requestId"] = json!(STORED);
        }
        q
    }
}

impl EventSink for Chain {
    fn post_events<'a>(
        &'a self,
        batch: EventsBatchRequest,
    ) -> BoxFuture<'a, Result<EventsBatchResponse, String>> {
        Box::pin(async move {
            let mut posts = self.posts.lock().unwrap();
            posts.push(batch.events.clone());
            if posts.len() == 1 {
                return Err(BEHIND_SHARD_POST_ERROR.to_string());
            }
            let first = batch.events[0].event_id.clone();
            Ok(EventsBatchResponse {
                accepted: u32::try_from(batch.events.len()).unwrap(),
                pending: vec![],
                reminted: [(first, STORED.to_string())].into(),
            })
        })
    }
    fn heartbeat<'a>(&'a self, _: HeartbeatRequest) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn heartbeat_tail<'a>(
        &'a self,
        _: HeartbeatRequest,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async { Ok(Some(TAIL.to_string())) })
    }
}

fn question(id: &str) -> Value {
    json!({"turn": 1, "kind": "needs-input", "blocking": true, "requestId": id, "n": 1, "reason": "no_changes", "text": "q",
           "options": ["finish"], "windowS": 600, "expiresAt": "2026-12-19T01:00:00Z"})
}

/// One chain: the question A is recorded, refused and re-minted to B by agentd, then stored as C by worker-api. Returns the recorder,
/// the stand-in and A.
async fn chain() -> (Arc<EventRecorder>, Arc<Chain>, String) {
    let sink = Arc::new(Chain::default());
    let rec = EventRecorder::new(RUN, "direct");
    let asked = rec.record_urgent_minted(EventType::TurnProgress, question);
    let (cancel, _) = tokio::sync::watch::channel(false);
    let log = MemoryLog::new();
    spawn_flusher(
        rec.clone(),
        sink.clone(),
        Duration::from_secs(600),
        Duration::from_secs(600),
        1,
        log.clone(),
        cancel,
    )
    .stop()
    .await;
    assert_eq!(
        sink.posts.lock().unwrap().len(),
        2,
        "refused once, posted again: {:?}",
        log.lines()
    );
    assert!(rec.drain().is_empty(), "{:?}", log.lines());
    (rec, sink, asked)
}

#[tokio::test]
async fn d309qfixfixfix_the_chain_case_maps_the_stored_id_to_the_first_id() {
    for _ in 0..CHAINS {
        let (rec, sink, asked) = chain().await;
        let b = sink.b();
        assert_ne!(b, asked, "agentd re-minted the question");
        assert_eq!(
            rec.reminted_from(STORED).as_deref(),
            Some(asked.as_str()),
            "an answer to the stored id reaches the window opened with the first id"
        );
        assert_eq!(
            rec.reminted_from(&b),
            None,
            "one entry per first id: B is stored under C, so no answer names B"
        );
        // The same pair noted again (a later answer that names it once more) keeps the first id.
        rec.note_reminted(&b, STORED);
        assert_eq!(rec.reminted_from(STORED).as_deref(), Some(asked.as_str()));
        assert_eq!(rec.reminted_from(&b), None);
    }
}

#[tokio::test]
async fn d309qfixfixfix_the_acknowledgement_in_the_chain_case_names_the_stored_id() {
    for _ in 0..CHAINS {
        let (rec, sink, asked) = chain().await;
        let accepted = Accepted {
            action: InstructAction::ContinueWithPrompt,
            text: Some("go on".into()),
            model: None,
            origin: InstructOrigin::User,
        };
        rec.record(
            EventType::TurnProgress,
            agentd::direct::waiting::received_event(&accepted, &asked, 3, &[], "Cline"),
        );
        let mut events = vec![sink.stored_question()];
        events.extend(rec.drain());
        let Payload::Inline { value } = &events[1].payload else {
            unreachable!()
        };
        assert_eq!(value["requestId"], json!(STORED), "{value}");
        let fold = harness_protocol::direct_input::fold_input(events.iter());
        assert!(
            fold.open.is_none(),
            "the answered question is still open: {fold:?}"
        );
    }
}

/// worker-api's route answering the first post that holds events with the map and, in the same answer, the person's answer to the
/// stored id. `posted` counts every post that holds events, the first and any later one, so a test that expects one sees a second. The one
/// other event these tests expect, the worker's word that it took the answer (issue 1375), is no such post: it names the stored id.
fn answer_with_map(posted: &Mutex<u32>, body: &str) -> String {
    let batch: EventsBatchRequest = serde_json::from_str(body).unwrap();
    let mut out = EventsBatchResponse {
        accepted: u32::try_from(batch.events.len()).unwrap(),
        pending: vec![],
        reminted: Default::default(),
    };
    let mut n = posted.lock().unwrap();
    let taken = |e: &harness_protocol::envelope::Envelope| match &e.payload {
        harness_protocol::envelope::Payload::Inline { value } => {
            value["answerTaken"]["requestId"] == STORED
        }
        harness_protocol::envelope::Payload::ClaimCheck { .. } => false,
    };
    if batch.events.iter().all(taken) {
        return serde_json::to_string(&out).unwrap();
    }
    *n += 1;
    if *n == 1 {
        out.reminted = [(batch.events[0].event_id.clone(), STORED.to_string())].into();
        out.pending = vec![PendingControl::Instruct {
            request_id: STORED.into(),
            action: InstructAction::Finish,
            text: None,
            model: None,
            origin: InstructOrigin::User,
        }];
    }
    serde_json::to_string(&out).unwrap()
}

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

#[tokio::test(flavor = "multi_thread")]
async fn d309qfixfixfix_controls_in_the_answer_that_carries_the_map_are_mapped() {
    let posted = Arc::new(Mutex::new(0u32));
    let p = posted.clone();
    let base = serve(move |body| answer_with_map(&p, &body));
    let rec = EventRecorder::new(RUN, "direct");
    let (controls, _) = TurnControls::new();
    controls.follow_reminted(&rec);
    let mut rx = controls.take_instructions().unwrap();
    let asked = rec.record_urgent_minted(EventType::TurnProgress, question);
    let mut window = Window::open(
        &asked,
        &Ask {
            reason: NeedsInputReason::NoChanges,
            options: vec![InstructAction::Finish],
            models: vec![],
            can_continue: false,
            window: Duration::from_secs(600),
        },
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
    assert_eq!(
        *posted.lock().unwrap(),
        1,
        "one post holds events (the question): a second post with events means it was sent again: {:?}",
        log.lines()
    );
    let ins = got
        .unwrap_or_else(|_| panic!("no answer reached the driver: {:?}", log.lines()))
        .unwrap();
    assert_eq!(
        ins.request_id, asked,
        "the answer in the same answer as the map names the stored id; the window waits on the id agentd made"
    );
    assert!(
        matches!(window.offer(&ins, Instant::now()), Verdict::Accept(_)),
        "the open window takes the answer"
    );
}
