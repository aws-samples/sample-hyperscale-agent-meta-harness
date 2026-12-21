//! Issue 308: a new session's agentd raises its event id generator above the newest stored id of its shard (`shardTail` of the heartbeat
//! answer) before it names its first event, so a restart after a clock step back makes no id below a stored one; a reader whose cursor is
//! the newest id it has read misses none of the new session's events. An answer without the member (a worker-api of an earlier release),
//! a heartbeat that fails and an id that is no ULID leave the generator as it was.
#![allow(clippy::unwrap_used)]

use agentd::BoxFuture;
use agentd::events::{EventRecorder, EventSink, seed_from_shard_tail};
use agentd::logging::MemoryLog;
use agentd::time::{UlidState, seed_from, ulid_from};
use harness_protocol::api::internal::{EventsBatchRequest, EventsBatchResponse, HeartbeatRequest};
use harness_protocol::envelope::EventType;
use serde_json::json;
use std::sync::Mutex;
use std::time::Duration;

/// The newest id of the shard: written at this millisecond by the session before, whose clock was ten minutes ahead of this one's.
const TAIL_MS: u64 = 1_800_000_600_000;
/// The new session's frozen clock: ten minutes behind the tail.
const NOW_MS: u64 = TAIL_MS - 600_000;

fn tail() -> String {
    ulid_from(TAIL_MS, &mut UlidState::default(), &mut || 0x00AB_CDEF)
}

/// A random source that goes down on every call (the worst case for a generator that trusts it to sort).
fn descending() -> impl FnMut() -> u128 {
    let mut next: u128 = (1 << 80) - 1;
    move || {
        next -= 0x1_0000_0000;
        next
    }
}

#[test]
fn i308_a_generator_seeded_from_the_tail_makes_ids_above_it_with_a_clock_ten_minutes_behind() {
    let mut state = UlidState::default();
    assert!(
        seed_from(&mut state, &tail()),
        "a newer tail raises the state"
    );
    let mut rng = descending();
    let ids: Vec<String> = (0..1000)
        .map(|_| ulid_from(NOW_MS, &mut state, &mut rng))
        .collect();
    assert!(ids[0] > tail(), "{} after {}", ids[0], tail());
    assert!(
        ids.windows(2).all(|w| w[0] < w[1]),
        "still strictly increasing"
    );
    // The clock catches up: a millisecond after the tail's takes it and a fresh random part, as before.
    let later = ulid_from(TAIL_MS + 1, &mut state, &mut rng);
    assert!(later > ids[999]);
    assert_eq!(state.last().0, TAIL_MS + 1);
}

#[test]
fn i308_a_seed_never_lowers_the_generator_and_a_value_that_is_no_ulid_is_ignored() {
    let mut state = UlidState::at(TAIL_MS + 5, 7);
    assert!(!seed_from(&mut state, &tail()), "an older tail");
    assert_eq!(state, UlidState::at(TAIL_MS + 5, 7));
    for bad in [
        "",
        "not-a-ulid",
        "8ZZZZZZZZZZZZZZZZZZZZZZZZZ",
        "01M9EYJH50ERGRKMC35MXKNVP",
    ] {
        assert!(!seed_from(&mut state, bad), "{bad:?}");
        assert_eq!(state, UlidState::at(TAIL_MS + 5, 7), "{bad:?}");
    }
}

// ---- the recorder of a new session ----------------------------------------------------------------------------------------------

type Rng = Box<dyn FnMut() -> u128 + Send>;
type Generator = Mutex<(UlidState, Option<Rng>)>;

/// One id of `generator`: a frozen clock ten minutes behind the tail and a descending random source.
fn mint_of(generator: &Generator) -> String {
    let mut guard = generator.lock().unwrap();
    let (state, rng) = &mut *guard;
    let rng = rng.get_or_insert_with(|| Box::new(descending()));
    ulid_from(NOW_MS, state, rng)
}

/// The generator of each recorder test: tests of one program may run in one process, so each has its own.
static SEEDED: Generator = Mutex::new((UlidState::at(0, 0), None));
static UNSEEDED: Generator = Mutex::new((UlidState::at(0, 0), None));

fn mint_seeded() -> String {
    mint_of(&SEEDED)
}
fn seed_seeded(id: &str) -> bool {
    seed_from(&mut SEEDED.lock().unwrap().0, id)
}
fn mint_unseeded() -> String {
    mint_of(&UNSEEDED)
}
fn seed_unseeded(id: &str) -> bool {
    seed_from(&mut UNSEEDED.lock().unwrap().0, id)
}

/// The internal API: its heartbeat answer names the shard's tail, or (`None`) is the answer of a worker-api without the member.
struct Plane {
    tail: Option<String>,
    heartbeats: Mutex<Vec<HeartbeatRequest>>,
}

impl EventSink for Plane {
    fn post_events<'a>(
        &'a self,
        batch: EventsBatchRequest,
    ) -> BoxFuture<'a, Result<EventsBatchResponse, String>> {
        Box::pin(async move {
            Ok(EventsBatchResponse {
                accepted: u32::try_from(batch.events.len()).unwrap(),
                pending: vec![],
                reminted: Default::default(),
            })
        })
    }
    fn heartbeat<'a>(&'a self, req: HeartbeatRequest) -> BoxFuture<'a, Result<(), String>> {
        self.heartbeats.lock().unwrap().push(req);
        Box::pin(async { Ok(()) })
    }
    fn heartbeat_tail<'a>(
        &'a self,
        req: HeartbeatRequest,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        self.heartbeats.lock().unwrap().push(req);
        let tail = self.tail.clone();
        Box::pin(async move { Ok(tail) })
    }
}

/// A new session (turn 2) whose recorder makes its ids with `mint` and `seed`: the seed from the plane's answer, then two events.
async fn session(
    tail: Option<String>,
    mint: fn() -> String,
    seed: fn(&str) -> bool,
) -> (
    Vec<String>,
    Vec<HeartbeatRequest>,
    Option<String>,
    Vec<String>,
) {
    let rec = EventRecorder::with_generator("01M9EYJH50ERGRKMC35MXKNVPN", "direct", mint, seed);
    let plane = Plane {
        tail,
        heartbeats: Mutex::new(vec![]),
    };
    let log = MemoryLog::default();
    let seeded = seed_from_shard_tail(&rec, &plane, 2, Duration::from_secs(5), &log).await;
    rec.record(EventType::TurnStarted, json!({"turn": 1}));
    rec.record(
        EventType::TurnProgress,
        json!({"kind": "message", "text": "a"}),
    );
    let ids = rec.drain().into_iter().map(|e| e.event_id).collect();
    (
        ids,
        plane.heartbeats.lock().unwrap().clone(),
        seeded,
        log.lines(),
    )
}

#[tokio::test]
async fn i308_a_new_recorder_with_a_clock_ten_minutes_behind_the_shard_tail_makes_ids_above_it() {
    let (ids, beats, seeded, log) = session(Some(tail()), mint_seeded, seed_seeded).await;
    assert_eq!(seeded.as_deref(), Some(tail().as_str()));
    assert_eq!(
        log,
        vec![
            "event ids seeded from the shard tail: the newest stored id is ahead of this session's clock".to_string()
        ],
        "one line, and it names no id"
    );
    assert_eq!(
        beats.len(),
        1,
        "the session's first heartbeat asks for the tail"
    );
    assert_eq!(
        (beats[0].agent_id.as_str(), beats[0].turn, beats[0].ending),
        ("direct", 2, None),
        "a plain heartbeat of the session"
    );
    assert!(
        ids.iter().all(|id| *id > tail()),
        "{ids:?} after {}",
        tail()
    );
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
}

#[tokio::test]
async fn i308_an_answer_without_the_member_leaves_the_ids_as_today() {
    let (ids, beats, seeded, log) = session(None, mint_unseeded, seed_unseeded).await;
    assert_eq!(seeded, None);
    assert!(
        log.is_empty(),
        "an answer without the member says nothing: {log:?}"
    );
    assert_eq!(beats.len(), 1);
    // As today: the first id takes the session's own clock, which is behind the tail.
    let today = ulid_from(NOW_MS, &mut UlidState::default(), &mut || 0);
    assert_eq!(
        ids[0][..10],
        today[..10],
        "the time part is the session's clock"
    );
    assert!(ids[0] < tail());
}

// ---- the whole session, through the real sink and the fake internal API --------------------------------------------------------

use crate::direct_support::{Direct, Opts};
use harness_protocol::runtime::TurnOutcome;

fn now_ms() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn i308_a_session_whose_clock_is_ten_minutes_behind_the_stored_tail_stores_every_event_above_it()
 {
    let d = Direct::start(Opts::default()).await;
    // The session before this one wrote its last event ten minutes ahead of this machine's clock.
    let ahead = ulid_from(now_ms() + 600_000, &mut UlidState::default(), &mut || {
        0x00AB_CDEF
    });
    d.aws.answer_shard_tail(&ahead);
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let ids: Vec<String> = d.aws.envelopes().into_iter().map(|e| e.event_id).collect();
    assert!(!ids.is_empty());
    let below: Vec<&String> = ids.iter().filter(|id| **id <= ahead).collect();
    assert!(
        below.is_empty(),
        "ids at or below the stored tail {ahead}: {below:?}"
    );
    assert!(
        d.log
            .lines()
            .iter()
            .any(|l| l.starts_with("event ids seeded from the shard tail")),
        "{:?}",
        d.log.lines()
    );
    assert!(
        !d.log.lines().iter().any(|l| l.contains(&ahead)),
        "the log names no id"
    );
}

// ---- a first heartbeat that fails or does not answer ------------------------------------------------------------------------------

/// The internal API of a session whose first heartbeat fails (`hang: false`) or never answers (`hang: true`).
struct Down {
    hang: bool,
}

impl EventSink for Down {
    fn post_events<'a>(
        &'a self,
        _batch: EventsBatchRequest,
    ) -> BoxFuture<'a, Result<EventsBatchResponse, String>> {
        Box::pin(async { Err("down".to_string()) })
    }
    fn heartbeat<'a>(&'a self, _req: HeartbeatRequest) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("down".to_string()) })
    }
    fn heartbeat_tail<'a>(
        &'a self,
        _req: HeartbeatRequest,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        let hang = self.hang;
        Box::pin(async move {
            if hang {
                std::future::pending::<()>().await;
            }
            Err("/internal/heartbeat returned 503".to_string())
        })
    }
}

/// Never moves: a test that sees `true` from it would know the seed ran.
fn seed_refused(_: &str) -> bool {
    panic!("a failed or late heartbeat must not seed")
}

#[tokio::test]
async fn i308_a_first_heartbeat_that_fails_seeds_nothing_and_says_so_without_an_id() {
    let rec = EventRecorder::with_generator("R1", "direct", tail, seed_refused);
    let log = MemoryLog::default();
    let seeded =
        seed_from_shard_tail(&rec, &Down { hang: false }, 2, Duration::from_secs(5), &log).await;
    assert_eq!(seeded, None);
    assert_eq!(
        log.lines(),
        vec![
            "event ids not seeded: first heartbeat failed: /internal/heartbeat returned 503"
                .to_string()
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn i308_a_first_heartbeat_with_no_answer_holds_the_session_back_no_longer_than_its_wait() {
    let rec = EventRecorder::with_generator("R1", "direct", tail, seed_refused);
    let log = MemoryLog::default();
    let t0 = tokio::time::Instant::now();
    let seeded = seed_from_shard_tail(
        &rec,
        &Down { hang: true },
        2,
        agentd::events::SHARD_TAIL_WAIT,
        &log,
    )
    .await;
    assert_eq!(seeded, None);
    assert_eq!(
        t0.elapsed(),
        agentd::events::SHARD_TAIL_WAIT,
        "the wait is the bound and no more"
    );
    assert_eq!(agentd::events::SHARD_TAIL_WAIT, Duration::from_secs(5));
    assert_eq!(
        log.lines(),
        vec!["event ids not seeded: no heartbeat answer within 5 s".to_string()]
    );
}
