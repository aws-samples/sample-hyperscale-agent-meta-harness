//! Review of row R43, findings 2, 3 and 5: what the series write records beside the next run.
//!
//! - Finding 2: the harness events of a series (`series-stopped`, `series-ended`) carry a time that has passed, the time on the series' clock
//!   of the start that wrote them (never the next start, which is in the future), in their `ts` and in the time part of their id, so they
//!   sort before the current run's later events; a second look at another second writes the same event. The next run's `run.created` has
//!   an id whose time is at or before the run's creation.
//! - Finding 3: the next run gets its search item (the prompt head, the model, the target), as control-api's start writes one, so the run
//!   list shows the waiting run of a series with its prompt and a search finds it.
//! - Finding 5: the next run does not keep the stage-version fields of the run it was copied from (`deploymentDigest`, `sourceTree`,
//!   `backendVersion`): they name the deployment that created the first run, and a run started after an update would report it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::api::v1::{Schedule, StartWhen};
use harness_protocol::common::{parse_utc_unix, rfc3339_of_unix};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::store::RunItem;
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const FIRST: &str = "2026-12-04T09:00:00Z";
const DAY: u32 = 86_400;
const PROMPT: &str = "Run the nightly dependency audit";

fn at_s(t: &str) -> i64 {
    parse_utc_unix(t).unwrap()
}

fn clock(s: i64) {
    set_clock(u64::try_from(s).unwrap() * 1_000);
}

async fn look(mem: &Mem) -> Value {
    let op: Op =
        serde_json::from_value(json!({"op": "hold-check", "runId": RUN, "checks": 1})).unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

/// The seeded run as the first run of a daily series from [`FIRST`], created on a stage of version 5.62, the clock at `now`.
fn series(now: i64, until: Option<&str>) -> Mem {
    clock(now);
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, PROMPT, MODEL);
    let mut runs = mem.0.runs.lock().unwrap();
    let r = runs.get_mut(RUN).unwrap();
    r.start_when = Some(Box::new(StartWhen {
        at: Some(FIRST.to_string()),
        after_run: None,
    }));
    r.schedule = Some(Box::new(Schedule {
        first_at: FIRST.to_string(),
        every_s: DAY,
        until: until.map(str::to_string),
    }));
    r.deployment_digest = Some("d".repeat(64));
    r.source_tree = Some("e".repeat(40));
    r.backend_version = Some("5.62".to_string());
    drop(runs);
    mem
}

fn next_run(mem: &Mem) -> RunItem {
    let next: Vec<RunItem> = mem
        .0
        .runs
        .lock()
        .unwrap()
        .values()
        .filter(|r| r.run_id != RUN)
        .cloned()
        .collect();
    assert_eq!(next.len(), 1, "{next:?}");
    next[0].clone()
}

/// The harness `run.waiting` events of the seeded run whose payload kind is `kind`.
fn waiting(mem: &Mem, kind: &str) -> Vec<Envelope> {
    mem.0
        .events
        .lock()
        .unwrap()
        .values()
        .filter(|e| e.run_id == RUN && e.event_type == EventType::RunWaiting)
        .filter(|e| e.authority == Authority::Harness)
        .filter(|e| matches!(&e.payload, Payload::Inline { value } if value["kind"] == kind))
        .cloned()
        .collect()
}

/// The milliseconds of the time part of a ULID (its first 10 characters, Crockford base 32).
fn ulid_ms(id: &str) -> i64 {
    const CROCKFORD: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    id.chars().take(10).fold(0i64, |acc, c| {
        acc * 32 + i64::try_from(CROCKFORD.find(c).unwrap()).unwrap()
    })
}

#[tokio::test]
async fn r43fix_a_series_stopped_event_carries_a_time_that_has_passed() {
    let now = at_s(FIRST) + 30;
    let mem = series(now, None);
    mem.fail(
        "create_series_run",
        RunSessionError::Unavailable("AccessDeniedException".into()),
    );
    assert_eq!(look(&mem).await["state"], "start");
    let stopped = waiting(&mem, "series-stopped");
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    let e = &stopped[0];
    // The time of the start on the series' clock: the time this run was due, which has passed.
    assert_eq!(e.ts, FIRST, "{e:?}");
    assert_eq!(ulid_ms(&e.event_id), at_s(FIRST) * 1_000, "{e:?}");
    assert!(ulid_ms(&e.event_id) <= now * 1_000);
}

#[tokio::test]
async fn r43fix_the_series_ended_event_is_written_once_by_looks_at_two_seconds() {
    let until = rfc3339_of_unix(at_s(FIRST) + i64::from(DAY) - 1);
    let mem = series(at_s(FIRST) + 2, Some(&until));
    assert_eq!(look(&mem).await["state"], "start");
    // The machine retried the task after a lost answer, three seconds later: the run is launched and the look answers start again.
    clock(at_s(FIRST) + 5);
    assert_eq!(look(&mem).await["state"], "start");
    let ended = waiting(&mem, "series-ended");
    assert_eq!(ended.len(), 1, "recorded once: {ended:?}");
    assert_eq!(ended[0].ts, FIRST, "{ended:?}");
}

#[tokio::test]
async fn r43fix_the_next_runs_run_created_has_an_id_at_or_before_its_creation() {
    let now = at_s(FIRST) + 40;
    let mem = series(now, None);
    look(&mem).await;
    let next = next_run(&mem);
    let created: Vec<Envelope> = mem
        .0
        .events
        .lock()
        .unwrap()
        .values()
        .filter(|e| e.run_id == next.run_id && e.event_type == EventType::RunCreated)
        .cloned()
        .collect();
    assert_eq!(created.len(), 1, "{created:?}");
    let e = &created[0];
    assert_eq!(e.ts, next.created_at);
    assert!(
        ulid_ms(&e.event_id) <= at_s(&next.created_at) * 1_000,
        "the id of run.created names a time after the run was created: {} > {}",
        ulid_ms(&e.event_id),
        at_s(&next.created_at) * 1_000
    );
}

#[tokio::test]
async fn r43fix_the_next_run_of_a_series_gets_its_search_item() {
    let mem = series(at_s(FIRST), None);
    look(&mem).await;
    let next = next_run(&mem);
    let items = mem.0.search_items.lock().unwrap().clone();
    let item = items
        .get(&search_key(&next))
        .unwrap_or_else(|| panic!("the next run {} has no search item: {items:?}", next.run_id));
    assert_eq!(
        item.get("runId").map(String::as_str),
        Some(next.run_id.as_str())
    );
    assert_eq!(item.get("createdAt"), Some(&next.created_at));
    assert_eq!(item.get("promptHead").map(String::as_str), Some(PROMPT));
    assert_eq!(item.get("model").map(String::as_str), Some(MODEL));
    assert_eq!(item.get("repository").map(String::as_str), Some("s3-only"));
}

#[tokio::test]
async fn r43fix_the_next_run_keeps_no_stage_version_of_the_run_it_was_copied_from() {
    let mem = series(at_s(FIRST), None);
    look(&mem).await;
    let next = next_run(&mem);
    assert_eq!(next.backend_version, None, "{next:?}");
    assert_eq!(next.deployment_digest, None, "{next:?}");
    assert_eq!(next.source_tree, None, "{next:?}");
    // The current run keeps its own.
    assert_eq!(mem.run().backend_version.as_deref(), Some("5.62"));
}

#[tokio::test]
async fn r43fix_the_series_stopped_event_of_a_hold_that_cannot_start_carries_a_time_that_has_passed()
 {
    let now = at_s(FIRST) + 50;
    let mem = series(now, None);
    mem.fail(
        "start_hold",
        RunSessionError::Unavailable("AccessDeniedException: states:StartExecution".into()),
    );
    assert_eq!(look(&mem).await["state"], "start");
    let stopped = waiting(&mem, "series-stopped");
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    assert_eq!(stopped[0].ts, FIRST, "{stopped:?}");
    assert_eq!(ulid_ms(&stopped[0].event_id), at_s(FIRST) * 1_000);
}
