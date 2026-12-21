//! Issue 309: worker-api refuses a batch of `/internal/events` that holds an event below the newest stored id of its shard, with nothing of
//! the batch stored (409 `event-behind-shard`). agentd then seeds its event id generator from the shard's tail,
//! re-mints every event of the refused batch in its order and posts again, on the final flush too, so no event is lost or written twice. A
//! plain failure keeps today's handling: the batch is requeued (or, on the final flush, given up with one log line).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::BoxFuture;
use agentd::events::{BEHIND_SHARD_POST_ERROR, EventRecorder, EventSink, spawn_flusher};
use agentd::logging::MemoryLog;
use agentd::time::{UlidState, seed_from, ulid_from};
use harness_protocol::api::internal::{EventsBatchRequest, EventsBatchResponse, HeartbeatRequest};
use harness_protocol::envelope::{Envelope, EventType};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const RUN: &str = "01M9EYJH50ERGRKMC35MXKNVPN";
/// The newest stored id of the shard: another writer's, at this millisecond.
const TAIL_MS: u64 = 1_800_000_600_000;
/// This session's clock: ten minutes behind the tail.
const NOW_MS: u64 = TAIL_MS - 600_000;

fn tail() -> String {
    ulid_from(TAIL_MS, &mut UlidState::default(), &mut || 0xAB_CDEF)
}

/// The internal API in front of one shard: it stores events as the append point does, in id order with no event below its newest id.
#[derive(Default)]
pub(crate) struct Shard {
    pub(crate) stored: Mutex<Vec<Envelope>>,
    posts: Mutex<Vec<Vec<String>>>,
    /// The refusals it answered.
    refused: Mutex<u32>,
    /// The tail answered by the heartbeat: the newest stored id.
    heartbeats: Mutex<u32>,
}

impl Shard {
    pub(crate) fn with_tail() -> Self {
        let s = Shard::default();
        let mut e = Envelope {
            schema_version: 1,
            event_id: tail(),
            run_id: RUN.into(),
            task_id: None,
            agent_id: Some("direct".into()),
            seq: 1,
            ts: "2026-12-18T00:00:00Z".into(),
            event_type: EventType::TurnProgress,
            authority: harness_protocol::envelope::Authority::Agent,
            payload: harness_protocol::envelope::Payload::Inline { value: json!({}) },
        };
        e.seq = 1;
        s.stored.lock().unwrap().push(e);
        s
    }
    fn ids(&self) -> Vec<String> {
        self.stored
            .lock()
            .unwrap()
            .iter()
            .map(|e| e.event_id.clone())
            .collect()
    }
}

impl EventSink for Shard {
    fn post_events<'a>(
        &'a self,
        batch: EventsBatchRequest,
    ) -> BoxFuture<'a, Result<EventsBatchResponse, String>> {
        Box::pin(async move {
            self.posts
                .lock()
                .unwrap()
                .push(batch.events.iter().map(|e| e.event_id.clone()).collect());
            let mut stored = self.stored.lock().unwrap();
            let last = stored
                .last()
                .map(|e| e.event_id.clone())
                .unwrap_or_default();
            if batch.events.iter().any(|e| e.event_id <= last) {
                *self.refused.lock().unwrap() += 1;
                return Err(BEHIND_SHARD_POST_ERROR.to_string());
            }
            let mut events = batch.events.clone();
            events.sort_by(|a, b| a.event_id.cmp(&b.event_id));
            stored.extend(events);
            Ok(EventsBatchResponse {
                accepted: u32::try_from(batch.events.len()).unwrap(),
                pending: vec![],
                reminted: Default::default(),
            })
        })
    }
    fn heartbeat<'a>(&'a self, _req: HeartbeatRequest) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn heartbeat_tail<'a>(
        &'a self,
        _req: HeartbeatRequest,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        *self.heartbeats.lock().unwrap() += 1;
        let tail = self
            .stored
            .lock()
            .unwrap()
            .last()
            .map(|e| e.event_id.clone());
        Box::pin(async move { Ok(tail) })
    }
}

type Generator = Mutex<UlidState>;

fn mint_of(g: &Generator) -> String {
    let mut state = g.lock().unwrap();
    let mut r = 0u128;
    ulid_from(NOW_MS, &mut state, &mut || {
        r += 1;
        r
    })
}

// One generator per test: tests of one program may share a process.
static TICK: Generator = Mutex::new(UlidState::at(0, 0));
static FINAL: Generator = Mutex::new(UlidState::at(0, 0));
fn mint_tick() -> String {
    mint_of(&TICK)
}
fn seed_tick(id: &str) -> bool {
    seed_from(&mut TICK.lock().unwrap(), id)
}
fn mint_final() -> String {
    mint_of(&FINAL)
}
fn seed_final(id: &str) -> bool {
    seed_from(&mut FINAL.lock().unwrap(), id)
}

fn record(rec: &EventRecorder, n: usize) {
    for i in 0..n {
        rec.record(EventType::TurnProgress, json!({"kind": "message", "i": i}));
    }
}

/// What the shard stored of the session: the payloads' `i` in stored order.
fn stored_payloads(shard: &Shard) -> Vec<i64> {
    shard
        .stored
        .lock()
        .unwrap()
        .iter()
        .skip(1)
        .map(|e| match &e.payload {
            harness_protocol::envelope::Payload::Inline { value } => value["i"].as_i64().unwrap(),
            _ => -1,
        })
        .collect()
}

pub(crate) async fn run_flusher(
    shard: Arc<Shard>,
    rec: Arc<EventRecorder>,
    wait: bool,
) -> Arc<MemoryLog> {
    let log = MemoryLog::new();
    let (cancel, _) = tokio::sync::watch::channel(false);
    let flusher = spawn_flusher(
        rec,
        shard,
        Duration::from_millis(20),
        Duration::from_secs(600),
        1,
        log.clone(),
        cancel,
    );
    if wait {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    flusher.stop().await;
    log
}

#[tokio::test]
async fn i309_a_refused_batch_is_seeded_re_minted_in_its_order_and_posted_again() {
    let shard = Arc::new(Shard::with_tail());
    let rec = EventRecorder::with_generator(RUN, "direct", mint_tick, seed_tick);
    record(&rec, 5);
    let log = run_flusher(shard.clone(), rec.clone(), true).await;
    assert_eq!(*shard.refused.lock().unwrap(), 1, "{:?}", log.lines());
    assert_eq!(
        *shard.heartbeats.lock().unwrap(),
        1,
        "the tail is read once"
    );
    assert_eq!(
        stored_payloads(&shard),
        vec![0, 1, 2, 3, 4],
        "each event once, in its order"
    );
    let ids = shard.ids();
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
    assert!(ids[1] > tail());
    assert!(
        log.lines().iter().any(|l| l.contains("event-behind-shard")),
        "{:?}",
        log.lines()
    );
}

#[tokio::test]
async fn i309_a_refusal_on_the_final_flush_is_re_minted_and_posted_again_not_dropped() {
    let shard = Arc::new(Shard::with_tail());
    let rec = EventRecorder::with_generator(RUN, "direct", mint_final, seed_final);
    // Nothing posts before the stop: the final flush meets the refusal.
    record(&rec, 3);
    let log = run_flusher(shard.clone(), rec.clone(), false).await;
    assert_eq!(*shard.refused.lock().unwrap(), 1, "{:?}", log.lines());
    assert_eq!(stored_payloads(&shard), vec![0, 1, 2]);
    assert!(rec.drain().is_empty(), "nothing left behind");
}

mod http {
    //! The HTTP sink reads the code of worker-api's 409 answer: `event-behind-shard` is the refusal; any other 409 stays the error it was.
    use crate::common::{self, CANARY_NONCE, creds};
    use agentd::creds::{CredStore, HttpRefresher, RefreshContext};
    use agentd::events::{BEHIND_SHARD_POST_ERROR, EventSink, HttpEventSink};
    use agentd::time::{SystemClock, format_rfc3339, now_unix};
    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::post;
    use harness_protocol::api::internal::EventsBatchRequest;
    use std::sync::Arc;

    async fn answering(code: &'static str) -> String {
        let app = Router::new().route(
            "/live/internal/events",
            post(move || async move {
                (
                    StatusCode::CONFLICT,
                    serde_json::json!({"code": code, "message": "refused"}).to_string(),
                )
            }),
        );
        let listener = common::reachable_tokio_listener();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    async fn post_once(base: &str) -> String {
        let store = CredStore::new(Arc::new(HttpRefresher::new()), Arc::new(SystemClock));
        let ctx = RefreshContext {
            run_id: "run1".into(),
            agent_id: "a1".into(),
            runtime_session_id: "run1-a1-session-000000000000000000001".into(),
            internal_api_url: format!("{base}/live"),
            region: "us-west-2".into(),
        };
        store
            .install(
                ctx,
                creds(&format_rfc3339(now_unix() + 3600)),
                CANARY_NONCE.into(),
            )
            .await;
        let sink = HttpEventSink::new(store, format!("{base}/live"), "us-west-2".into());
        let batch = EventsBatchRequest {
            run_id: "run1".into(),
            agent_id: "a1".into(),
            events: vec![],
            take_controls: None,
        };
        sink.post_events(batch).await.unwrap_err()
    }

    #[tokio::test]
    async fn i309_the_sink_reads_a_409_event_behind_shard_as_the_refusal_and_another_409_as_before()
    {
        assert_eq!(
            post_once(&answering("event-behind-shard").await).await,
            BEHIND_SHARD_POST_ERROR
        );
        assert_eq!(
            post_once(&answering("stale-generation").await).await,
            "/internal/events returned 409"
        );
    }
}

mod question {
    //! Issue 309: a blocking question's event id IS its request id: control-api admits an answer only for an event whose
    //! payload's `requestId` equals its event id, and agentd's open window waits on the id it minted. A re-mint of the question must keep it
    //! answerable: the stored payload names the new id, and an answer to the new id reaches the window as an answer to its request.
    use super::{RUN, Shard, UlidState, run_flusher, seed_from, ulid_from};
    use agentd::events::{EventRecorder, TurnControls};
    use harness_protocol::api::internal::PendingControl;
    use harness_protocol::direct::{InstructAction, InstructOrigin};
    use harness_protocol::envelope::{EventType, Payload};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    static GEN: Mutex<UlidState> = Mutex::new(UlidState::at(0, 0));
    fn mint() -> String {
        let mut s = GEN.lock().unwrap();
        let mut r = 0u128;
        ulid_from(super::NOW_MS, &mut s, &mut || {
            r += 1;
            r
        })
    }
    fn seed(id: &str) -> bool {
        seed_from(&mut GEN.lock().unwrap(), id)
    }
    static GEN2: Mutex<UlidState> = Mutex::new(UlidState::at(0, 0));
    fn mint2() -> String {
        let mut s = GEN2.lock().unwrap();
        let mut r = 0u128;
        ulid_from(super::NOW_MS, &mut s, &mut || {
            r += 1;
            r
        })
    }
    fn seed2(id: &str) -> bool {
        seed_from(&mut GEN2.lock().unwrap(), id)
    }

    #[tokio::test]
    async fn i309_a_reminted_question_names_its_new_id_in_its_payload() {
        let shard = Arc::new(Shard::with_tail());
        let rec = EventRecorder::with_generator(RUN, "direct", mint, seed);
        let old = rec.record_urgent_minted(EventType::TurnProgress, |id| {
            json!({"kind": "needs-input", "blocking": true, "requestId": id, "n": 1, "reason": "no_changes"})
        });
        rec.record(
            EventType::TurnProgress,
            json!({"kind": "message", "text": "other", "requestId": "untouched"}),
        );
        let _log = run_flusher(shard.clone(), rec.clone(), false).await;
        let stored = shard.stored.lock().unwrap().clone();
        assert_eq!(stored.len(), 3, "the tail and the two events");
        let q = &stored[1];
        let Payload::Inline { value } = &q.payload else {
            unreachable!()
        };
        assert_ne!(q.event_id, old, "the question was re-minted");
        assert_eq!(
            value["requestId"],
            json!(q.event_id),
            "its request id is its new event id"
        );
        let Payload::Inline { value: other } = &stored[2].payload else {
            unreachable!()
        };
        assert_eq!(
            other["requestId"],
            json!("untouched"),
            "only a payload that named its own old id changes"
        );
    }

    #[tokio::test]
    async fn i309_an_answer_to_a_reminted_question_reaches_the_window_as_an_answer_to_its_request()
    {
        let shard = Arc::new(Shard::with_tail());
        let rec = EventRecorder::with_generator(RUN, "direct", mint2, seed2);
        let old = rec.record_urgent_minted(EventType::TurnProgress, |id| {
            json!({"kind": "needs-input", "blocking": true, "requestId": id, "n": 1, "reason": "no_changes"})
        });
        let _log = run_flusher(shard.clone(), rec.clone(), false).await;
        let q = shard.stored.lock().unwrap()[1].clone();
        assert_ne!(q.event_id, old, "the question was re-minted");
        // The answer names the new id; the driver's window still holds the id it opened with.
        let (controls, _) = TurnControls::new();
        controls.follow_reminted(&rec);
        let mut rx = controls.take_instructions().unwrap();
        controls.deliver(&[PendingControl::Instruct {
            request_id: q.event_id.clone(),
            action: InstructAction::Finish,
            text: None,
            model: None,
            origin: InstructOrigin::User,
        }]);
        assert_eq!(rx.try_recv().unwrap().request_id, old);
    }
}

mod twice {
    //! Issue 309: an event re-minted twice (two refusals in a row) still maps to the id it was made with.
    use super::{RUN, UlidState, seed_from, ulid_from};
    use agentd::BoxFuture;
    use agentd::events::{BEHIND_SHARD_POST_ERROR, EventRecorder, EventSink, spawn_flusher};
    use agentd::logging::MemoryLog;
    use harness_protocol::api::internal::{
        EventsBatchRequest, EventsBatchResponse, HeartbeatRequest,
    };
    use harness_protocol::envelope::{Envelope, EventType};
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    static GEN: Mutex<UlidState> = Mutex::new(UlidState::at(0, 0));
    fn mint() -> String {
        let mut s = GEN.lock().unwrap();
        let mut r = 0u128;
        ulid_from(super::NOW_MS, &mut s, &mut || {
            r += 1;
            r
        })
    }
    fn seed(id: &str) -> bool {
        seed_from(&mut GEN.lock().unwrap(), id)
    }

    /// Refuses the first `n` posts, then stores.
    struct Twice {
        left: Mutex<u32>,
        stored: Mutex<Vec<Envelope>>,
    }
    impl EventSink for Twice {
        fn post_events<'a>(
            &'a self,
            b: EventsBatchRequest,
        ) -> BoxFuture<'a, Result<EventsBatchResponse, String>> {
            Box::pin(async move {
                let mut left = self.left.lock().unwrap();
                if *left > 0 {
                    *left -= 1;
                    return Err(BEHIND_SHARD_POST_ERROR.to_string());
                }
                self.stored.lock().unwrap().extend(b.events.clone());
                Ok(EventsBatchResponse {
                    accepted: 1,
                    pending: vec![],
                    reminted: Default::default(),
                })
            })
        }
        fn heartbeat<'a>(&'a self, _: HeartbeatRequest) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn i309_an_event_re_minted_twice_maps_to_the_id_it_was_made_with() {
        let sink = Arc::new(Twice {
            left: Mutex::new(2),
            stored: Mutex::new(vec![]),
        });
        let rec = EventRecorder::with_generator(RUN, "direct", mint, seed);
        let old = rec.record_urgent_minted(
            EventType::TurnProgress,
            |id| json!({"kind": "needs-input", "requestId": id}),
        );
        let log = MemoryLog::new();
        let (cancel, _) = tokio::sync::watch::channel(false);
        spawn_flusher(
            rec.clone(),
            sink.clone(),
            Duration::from_secs(600),
            Duration::from_secs(600),
            1,
            log,
            cancel,
        )
        .stop()
        .await;
        let stored = sink.stored.lock().unwrap().clone();
        assert_eq!(stored.len(), 1);
        assert_ne!(stored[0].event_id, old);
        assert_eq!(
            rec.reminted_from(&stored[0].event_id).as_deref(),
            Some(old.as_str())
        );
    }
}
