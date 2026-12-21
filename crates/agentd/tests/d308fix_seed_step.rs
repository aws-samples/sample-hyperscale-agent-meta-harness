//! Issue 308, the review of the seed: two writers that continue one shard from the same tail never make the same event id.
//!
//! worker-api stores the events of a fenced session (its last words), and the machine of that session can live on for about a minute,
//! so the old session and the new one may write one shard at the same time. The old session's newest id IS the tail, and its next id
//! with a clock behind the tail's millisecond is the tail plus one. A seed that put the new generator exactly at the tail made the new
//! session's first id the tail plus one as well, and the store keeps the later of two writes of one key. The seed therefore starts the
//! new generator at a fresh random step above the tail (at least 2^32), so each writer counts from its own point.
//!
//! The log line of the seed says what it found: a tail ahead of the session's clock, a clock that is not behind it, a text that is no
//! event id, or a generator that is already after the tail.
#![allow(clippy::unwrap_used)]

use agentd::BoxFuture;
use agentd::events::{EventRecorder, EventSink, seed_from_shard_tail};
use agentd::logging::MemoryLog;
use agentd::time::{SEED_STEP_MIN, UlidState, seed_from, seed_from_with, ulid_from};
use harness_protocol::api::internal::{EventsBatchRequest, EventsBatchResponse, HeartbeatRequest};
use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::Duration;

const RAND_MAX: u128 = (1 << 80) - 1;
/// The newest stored id of the shard: written by the session before, at this millisecond.
const TAIL_MS: u64 = 1_800_000_600_000;
/// The clock of both writers: ten minutes behind the tail.
const NOW_MS: u64 = TAIL_MS - 600_000;
const TAIL_RAND: u128 = 0x00AB_CDEF;

fn tail() -> String {
    ulid_from(TAIL_MS, &mut UlidState::default(), &mut || TAIL_RAND)
}

/// A random source that goes down on every call (the worst case for a generator that trusts it to sort).
fn descending() -> impl FnMut() -> u128 {
    let mut next: u128 = RAND_MAX;
    move || {
        next -= 0x1_0000_0000;
        next
    }
}

fn ids_of(state: &mut UlidState, n: usize) -> Vec<String> {
    let mut rng = descending();
    (0..n).map(|_| ulid_from(NOW_MS, state, &mut rng)).collect()
}

/// The 128-bit value of a state's newest id.
fn value((ms, rand): (u64, u128)) -> u128 {
    (u128::from(ms) << 80) | rand
}

#[test]
fn d308fix_a_seeded_generator_and_the_old_session_at_the_tail_make_disjoint_ids_with_a_clock_behind_it()
 {
    // The old session: its newest id is the tail, and its clock has stepped back behind the tail's millisecond.
    let mut old = UlidState::at(TAIL_MS, TAIL_RAND);
    // The new session: seeded from the same tail.
    let mut new = UlidState::default();
    assert!(seed_from(&mut new, &tail()));
    let old_ids = ids_of(&mut old, 1000);
    let new_ids = ids_of(&mut new, 1000);
    assert!(
        new_ids.iter().all(|id| *id > tail()),
        "every id of the new session sorts above the tail"
    );
    let old_set: BTreeSet<&String> = old_ids.iter().collect();
    let shared: Vec<&String> = new_ids.iter().filter(|id| old_set.contains(id)).collect();
    assert!(
        shared.is_empty(),
        "two writers of one shard made {} equal ids, the first {:?}",
        shared.len(),
        shared.first()
    );
}

#[test]
fn d308fix_two_generators_seeded_from_one_tail_make_disjoint_ids() {
    let mut a = UlidState::default();
    let mut b = UlidState::default();
    assert!(seed_from(&mut a, &tail()));
    assert!(seed_from(&mut b, &tail()));
    let a_ids = ids_of(&mut a, 1000);
    let b_ids = ids_of(&mut b, 1000);
    let a_set: BTreeSet<&String> = a_ids.iter().collect();
    let shared = b_ids.iter().filter(|id| a_set.contains(id)).count();
    assert_eq!(shared, 0, "two seeded sessions made equal ids");
}

#[test]
fn d308fix_the_seed_starts_a_fresh_random_step_of_at_least_2_pow_32_above_the_tail() {
    let base = value((TAIL_MS, TAIL_RAND));
    let mut steps = BTreeSet::new();
    for _ in 0..8 {
        let mut state = UlidState::default();
        assert!(seed_from(&mut state, &tail()));
        let step = value(state.last()) - base;
        assert!(
            step >= 1 << 32,
            "the seed's step above the tail is {step}, below 2^32"
        );
        assert!(
            step < (1 << 62) + (1 << 32),
            "the seed's step is {step}, beyond its range"
        );
        steps.insert(step);
    }
    assert!(steps.len() > 1, "eight seeds took one step: {steps:?}");
}

/// The bounds of the step with a fixed random source: a random part of zero steps exactly 2^32 above the tail, a full one 2^32 + 2^62 - 1.
#[test]
fn d308fix_the_step_is_2_pow_32_plus_the_low_62_bits_of_the_random_source() {
    let base = value((TAIL_MS, TAIL_RAND));
    for (random, step) in [
        (0, 1u128 << 32),
        (u128::MAX, (1 << 32) + (1 << 62) - 1),
        ((1 << 62) | 5, (1 << 32) + 5),
    ] {
        let mut state = UlidState::default();
        assert!(seed_from_with(&mut state, &tail(), &mut || random));
        assert_eq!(
            value(state.last()) - base,
            step,
            "random source {random:#x}"
        );
    }
    assert_eq!(SEED_STEP_MIN, 1 << 32);
}

#[test]
fn d308fix_a_step_past_the_full_random_part_carries_into_the_next_millisecond() {
    let full = ulid_from(TAIL_MS, &mut UlidState::default(), &mut || RAND_MAX - 5);
    let mut state = UlidState::default();
    assert!(seed_from(&mut state, &full));
    assert_eq!(
        state.last().0,
        TAIL_MS + 1,
        "the step carried into the millisecond"
    );
    let ids = ids_of(&mut state, 10);
    assert!(ids.iter().all(|id| *id > full));
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
}

// ---- the log line of the seed ---------------------------------------------------------------------------------------------------

/// The internal API: its first heartbeat answers `tail` as the shard's tail.
struct Plane {
    tail: String,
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
    fn heartbeat<'a>(&'a self, _req: HeartbeatRequest) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn heartbeat_tail<'a>(
        &'a self,
        _req: HeartbeatRequest,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        let tail = self.tail.clone();
        Box::pin(async move { Ok(Some(tail)) })
    }
}

fn wall_ms() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

async fn seed_line(rec: &EventRecorder, tail: &str) -> Vec<String> {
    let log = MemoryLog::default();
    let plane = Plane {
        tail: tail.to_string(),
    };
    let seeded = seed_from_shard_tail(rec, &plane, 2, Duration::from_secs(5), &log).await;
    assert_eq!(seeded.as_deref(), Some(tail));
    log.lines()
}

/// The recorder of a new process (nextest runs each test in a process of its own, so its generator has made no id yet), and a stored
/// tail ten minutes behind this machine's clock: the generator moves, and the clock is not behind the tail.
#[tokio::test]
async fn d308fix_a_tail_behind_the_clock_is_not_logged_as_ahead_of_it() {
    let behind = ulid_from(wall_ms() - 600_000, &mut UlidState::default(), &mut || 7);
    let rec = EventRecorder::new("R1", "direct");
    assert_eq!(
        seed_line(&rec, &behind).await,
        vec![
            "event ids seeded from the shard tail: this session's clock is not behind it"
                .to_string()
        ]
    );
}

/// The same recorder and a tail ten minutes ahead of this machine's clock: the line the run before pinned stays.
#[tokio::test]
async fn d308fix_a_tail_ahead_of_the_clock_is_logged_as_ahead_of_it() {
    let ahead = ulid_from(wall_ms() + 600_000, &mut UlidState::default(), &mut || 7);
    let rec = EventRecorder::new("R1", "direct");
    assert_eq!(
        seed_line(&rec, &ahead).await,
        vec!["event ids seeded from the shard tail: the newest stored id is ahead of this session's clock".to_string()]
    );
}

static NOT_ULID: Mutex<UlidState> = Mutex::new(UlidState::at(0, 0));

fn mint_not_ulid() -> String {
    ulid_from(NOW_MS, &mut NOT_ULID.lock().unwrap(), &mut || 1)
}
fn seed_not_ulid(id: &str) -> bool {
    seed_from(&mut NOT_ULID.lock().unwrap(), id)
}

#[tokio::test]
async fn d308fix_a_tail_that_is_no_event_id_is_logged_as_such() {
    let rec = EventRecorder::with_generator("R1", "direct", mint_not_ulid, seed_not_ulid);
    assert_eq!(
        seed_line(&rec, "not-a-ulid").await,
        vec!["event ids not seeded: the shard tail is no event id".to_string()]
    );
    assert_eq!(*NOT_ULID.lock().unwrap(), UlidState::at(0, 0));
}

static AFTER: Mutex<UlidState> = Mutex::new(UlidState::at(TAIL_MS + 5, 7));

fn mint_after() -> String {
    ulid_from(NOW_MS, &mut AFTER.lock().unwrap(), &mut || 1)
}
fn seed_after(id: &str) -> bool {
    seed_from(&mut AFTER.lock().unwrap(), id)
}

#[tokio::test]
async fn d308fix_a_generator_already_after_the_tail_is_logged_as_such() {
    let rec = EventRecorder::with_generator("R1", "direct", mint_after, seed_after);
    assert_eq!(
        seed_line(&rec, &tail()).await,
        vec![
            "event ids not seeded: this session's generator is already after the shard tail"
                .to_string()
        ]
    );
    assert_eq!(*AFTER.lock().unwrap(), UlidState::at(TAIL_MS + 5, 7));
}
