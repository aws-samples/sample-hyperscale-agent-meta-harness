//! The read of a stopped session's storage says how full that storage is (`src/direct/recover.rs`).
//!
//! A run whose repository fills the session's storage loses session after session, and each new session starts from the same files
//! (issue 1101: 944 MiB used against a stop mark of 960 MiB in three sessions in a row). The worker that reads a lost session's storage
//! back measures the storage with the walk of its disk rule (no test write: the read writes nothing under the storage's root) and
//! answers the number, whether the walk was cut short, the stop mark in force and whether the number is at or above the early mark of
//! that rule. The service decides with it whether another session starts. A stage that switched the workspace check off answers no
//! reading. The copy is stored as before in every case, also when the walk does not answer: its wait has a limit inside the request's,
//! and a reading missed that way is no reading.
//!
//! Item: issue 1101.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::b854_support;
#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::direct::disk::{DiskProbe, Reading};
use agentd::direct::recover;
use agentd::direct::snapshot::GiveUp;
use agentd::logging::MemoryLog;
use agentd::server::App;
use b854_support::{ATTEMPT, Stopped, stopped_session, storage_owner};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// A new machine on the stopped session's storage whose disk rule has the stop mark `limit_mb` (0: the workspace check is off).
fn app_with_limit(s: &Stopped, label: &str, limit_mb: u64) -> Arc<App> {
    app_and_log(s, label, limit_mb).0
}

/// [`app_with_limit`] and the machine's log.
fn app_and_log(s: &Stopped, label: &str, limit_mb: u64) -> (Arc<App>, Arc<MemoryLog>) {
    let mut cfg = s.d.app.cfg.clone();
    cfg.workspace_root = s.storage();
    cfg.data_root = s.d.dir.join(format!("var-lib-{label}"));
    cfg.runtime_dir = s.d.dir.join(format!("run-{label}"));
    cfg.direct.marker_owner = storage_owner(s);
    cfg.direct.workspace_limit_mb = limit_mb;
    let log = MemoryLog::new();
    (App::new(cfg, log.clone()), log)
}

/// Writes a file of `mib` MiB into the stopped session's work tree, after its last stored copy.
fn fill(s: &Stopped, mib: usize) {
    std::fs::write(s.d.worktree().join("data.bin"), vec![7u8; mib << 20]).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn i1101_the_read_says_the_storage_is_nearly_full_by_the_workers_own_rule() {
    let s = stopped_session().await;
    fill(&s, 3);
    let app = app_with_limit(&s, "full", 3);
    let answer = recover::handle(&app, &s.request(ATTEMPT)).await;
    let v = serde_json::to_value(&answer).unwrap();
    assert!(answer.recovered, "the copy is stored as before: {v}");
    let reading = &v["storage"];
    let used = reading["usedMib"].as_u64().unwrap_or_default();
    assert!(
        used >= 3,
        "the walk counts the file that fills the storage: {v}"
    );
    assert_eq!(reading["stopMarkMib"], 3, "{v}");
    assert_eq!(reading["nearlyFull"], true, "{v}");
    assert_eq!(reading["partial"], false, "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1101_a_storage_with_room_is_answered_with_its_numbers_and_not_nearly_full() {
    let s = stopped_session().await;
    fill(&s, 3);
    let app = app_with_limit(&s, "room", 960);
    let answer = recover::handle(&app, &s.request(ATTEMPT)).await;
    let v = serde_json::to_value(&answer).unwrap();
    assert!(answer.recovered, "{v}");
    let reading = &v["storage"];
    assert!(reading["usedMib"].as_u64().unwrap_or_default() >= 3, "{v}");
    assert_eq!(reading["stopMarkMib"], 960, "{v}");
    assert_eq!(reading["nearlyFull"], false, "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1101_a_stage_that_switched_the_workspace_check_off_answers_no_reading() {
    let s = stopped_session().await;
    fill(&s, 3);
    let app = app_with_limit(&s, "off", 0);
    let answer = recover::handle(&app, &s.request(ATTEMPT)).await;
    let v = serde_json::to_value(&answer).unwrap();
    assert!(answer.recovered, "{v}");
    assert!(v.get("storage").is_none(), "{v}");
}

/// A storage whose walk never answers: a file call of the walk that does not return. It counts the walks it was asked for.
#[derive(Debug, Default)]
struct WalkNeverAnswers {
    walks: AtomicU32,
}

impl DiskProbe for WalkNeverAnswers {
    fn measure(&self) -> BoxFuture<'_, Reading> {
        Box::pin(async { Reading::default() })
    }

    fn storage_used(&self) -> BoxFuture<'_, (Option<u64>, bool)> {
        self.walks.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::pending())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1101_a_walk_that_never_answers_leaves_no_reading_and_the_answer_names_the_stored_copy_in_time()
 {
    let s = stopped_session().await;
    fill(&s, 3);
    let (app, log) = app_and_log(&s, "walk-never-answers", 960);
    let req = s.request(ATTEMPT);
    let budget = Duration::from_secs(u64::from(req.budget_s));
    let give_up = GiveUp::at(Some(tokio::time::Instant::now() + budget));
    let probe = WalkNeverAnswers::default();
    let asked = Instant::now();
    let answer = tokio::time::timeout(
        budget + Duration::from_secs(10),
        recover::handle_with_probe(&app, &req, &give_up, &probe),
    )
    .await;
    let waited = asked.elapsed();
    let lines = log.lines().join("\n");
    assert_eq!(
        probe.walks.load(Ordering::SeqCst),
        1,
        "TRIGGER PRESENT: the read asked the walk once\n{lines}"
    );
    let answer = answer.unwrap_or_else(|_| {
        panic!("the answer did not come within the request's budget and 10 s more: the walk held it back ({waited:?})\n{lines}")
    });
    let v = serde_json::to_value(&answer).unwrap();
    assert!(answer.recovered, "the stored copy is named: {v}\n{lines}");
    assert!(v["copy"]["headSha"].is_string(), "{v}");
    assert!(
        v.get("storage").is_none(),
        "a reading the walk did not give is no reading: {v}"
    );
    assert!(
        waited < budget,
        "the answer came within the request's budget ({budget:?}): {waited:?}"
    );
    assert!(
        lines.contains("the storage gave no reading within"),
        "the worker's log says that the reading was missed:\n{lines}"
    );
}

/// A walk that answers `used` MiB after `after` (None: it never answers).
#[derive(Debug)]
struct TimedWalk {
    after: Option<Duration>,
    used: u64,
}

impl DiskProbe for TimedWalk {
    fn measure(&self) -> BoxFuture<'_, Reading> {
        Box::pin(async { Reading::default() })
    }

    fn storage_used(&self) -> BoxFuture<'_, (Option<u64>, bool)> {
        let after = self.after;
        let used = self.used;
        Box::pin(async move {
            match after {
                None => std::future::pending::<(Option<u64>, bool)>().await,
                Some(d) => {
                    tokio::time::sleep(d).await;
                    (Some(used), false)
                }
            }
        })
    }
}

/// The read-back of the stopped session with this budget and walk, waited for at most `outer`: the answer as JSON and the time it took.
async fn ask_with(
    app: &Arc<App>,
    s: &Stopped,
    budget_s: u32,
    walk: &TimedWalk,
    outer: Duration,
) -> (Option<serde_json::Value>, Duration) {
    let mut req = s.request(ATTEMPT);
    req.budget_s = budget_s;
    let budget = Duration::from_secs(u64::from(budget_s));
    let give_up = GiveUp::at(Some(tokio::time::Instant::now() + budget));
    let t = Instant::now();
    let answer =
        tokio::time::timeout(outer, recover::handle_with_probe(app, &req, &give_up, walk)).await;
    (
        answer.ok().map(|a| serde_json::to_value(&a).unwrap()),
        t.elapsed(),
    )
}

/// The storage reading's limit is the request's budget when that is shorter than the limit of 10 s: with a budget of 3 s, a walk that
/// never answers holds the answer for less than 5 s, and the answer has no reading.
#[tokio::test(flavor = "multi_thread")]
async fn i1101_a_budget_shorter_than_the_limit_bounds_the_wait_for_a_walk_that_never_answers() {
    let s = stopped_session().await;
    let (app, log) = app_and_log(&s, "short", 960);
    let (v, waited) = ask_with(
        &app,
        &s,
        3,
        &TimedWalk {
            after: None,
            used: 0,
        },
        Duration::from_secs(9),
    )
    .await;
    let lines = log.lines().join("\n");
    let v = v.unwrap_or_else(|| {
        panic!("no answer within 9 s for a budget of 3 s ({waited:?})\n{lines}")
    });
    assert!(v.get("storage").is_none(), "{v}");
    assert!(
        waited < Duration::from_secs(5),
        "waited {waited:?} for a budget of 3 s"
    );
    assert!(
        lines.contains("the storage gave no reading within 3 s"),
        "{lines}"
    );
}

/// A walk of seven seconds is inside the limit of 10 s: the answer carries its number.
#[tokio::test(flavor = "multi_thread")]
async fn i1101_a_healthy_walk_of_seven_seconds_still_gives_its_number() {
    let s = stopped_session().await;
    let (app, log) = app_and_log(&s, "seven", 960);
    let (v, waited) = ask_with(
        &app,
        &s,
        60,
        &TimedWalk {
            after: Some(Duration::from_secs(7)),
            used: 500,
        },
        Duration::from_secs(70),
    )
    .await;
    let lines = log.lines().join("\n");
    let v = v.unwrap_or_else(|| panic!("no answer ({waited:?})\n{lines}"));
    assert_eq!(
        v["storage"]["usedMib"], 500,
        "a walk inside the limit was dropped: {v}\n{lines}"
    );
    assert_eq!(v["storage"]["nearlyFull"], false, "{v}");
}
