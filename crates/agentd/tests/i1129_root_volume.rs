//! The root volume after a tool result or a failed copy that named no space left (issue 1129).
//!
//! A session has two disks. The storage watch's test write goes to the session's storage, where the checkout is. The private
//! repository of the copies of the work and the engine's temp folder are on the root volume. A tool result named no space left on
//! device while the root volume was full: the storage took the watch's write, the log said so, and a copy failed seconds later
//! with no word to the user. These tests hold that the watch then also looks at the root volume, says a refused test write there
//! once per stretch, says a low root volume once per crossing together with the prompt loop's own warning, and adds nothing when the
//! probe does not measure the root volume.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::BoxFuture;
use agentd::direct::disk::{
    DiskCheck, DiskProbe, DiskWatch, HostDisk, Limits, Reading, RootCheck, RootUnread,
    root_low_words,
};
use agentd::direct::storage_watch::{
    Seen, StorageWatch, StorageWrites, WatchSetup, WatchTask, WriteError,
};
use agentd::events::EventRecorder;
use agentd::logging::MemoryLog;
use harness_protocol::envelope::{Envelope, EventType, Payload};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

const RUN: &str = "01K6A0000000000000000000S7";

/// Writes to the session's storage that the storage always takes.
#[derive(Debug, Default)]
struct Takes {
    tests: AtomicU32,
}

impl StorageWrites for Takes {
    fn test(&self, _run_dir: &Path) -> Result<(), WriteError> {
        self.tests.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn marker(&self, _run_dir: &Path, _bytes: &[u8]) -> Result<(), WriteError> {
        Ok(())
    }
}

/// A probe whose root-volume check answers from a list (then the last answer again) and counts its calls.
#[derive(Debug)]
struct Root {
    answers: Mutex<VecDeque<RootCheck>>,
    last: Mutex<RootCheck>,
    checks: AtomicU32,
}

impl Root {
    fn new(answers: Vec<RootCheck>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into()),
            last: Mutex::new(RootCheck::default()),
            checks: AtomicU32::new(0),
        })
    }

    fn checks(&self) -> u32 {
        self.checks.load(Ordering::SeqCst)
    }
}

impl DiskProbe for Root {
    fn measure(&self) -> BoxFuture<'_, Reading> {
        Box::pin(async { Reading::default() })
    }

    fn storage_used(&self) -> BoxFuture<'_, (Option<u64>, bool)> {
        Box::pin(async { (Some(3), false) })
    }

    fn root_check(&self) -> BoxFuture<'_, RootCheck> {
        Box::pin(async move {
            self.checks.fetch_add(1, Ordering::SeqCst);
            let next = self.answers.lock().unwrap().pop_front();
            let mut last = self.last.lock().unwrap();
            if let Some(next) = next {
                *last = next;
            }
            *last
        })
    }
}

/// A full root volume: no room, and the test write there refused with errno 28.
fn full() -> RootCheck {
    RootCheck {
        free_mb: Some(0),
        writable: Some(false),
        errno: Some(28),
        unread: None,
    }
}

/// A root volume with room above the low mark that took the test write.
fn roomy() -> RootCheck {
    RootCheck {
        free_mb: Some(4000),
        writable: Some(true),
        errno: None,
        unread: None,
    }
}

/// A root volume below the low mark (512 MiB by default) that still took the test write.
fn low() -> RootCheck {
    RootCheck {
        free_mb: Some(100),
        writable: Some(true),
        errno: None,
        unread: None,
    }
}

struct Rig {
    watch: StorageWatch,
    task: Option<WatchTask>,
    probe: Arc<Root>,
    writes: Arc<Takes>,
    rec: Arc<EventRecorder>,
    log: Arc<MemoryLog>,
    seen: Vec<Envelope>,
}

fn rig_with(answers: Vec<RootCheck>, latch: Option<Arc<AtomicBool>>) -> Rig {
    let probe = Root::new(answers);
    let writes = Arc::new(Takes::default());
    let rec = EventRecorder::new(RUN, "direct");
    let log = MemoryLog::new();
    let mut watch = StorageWatch::new(WatchSetup {
        writes: writes.clone(),
        probe: probe.clone(),
        rec: rec.clone(),
        log: log.clone(),
        run_id: RUN.to_string(),
        session: 1,
        run_dir: common::scratch("i1129-watch"),
        limits: Limits::default(),
        test_refusal: false,
    });
    if let Some(latch) = latch {
        watch = watch.with_root_latch(latch);
    }
    let task = Some(watch.start());
    Rig {
        watch,
        task,
        probe,
        writes,
        rec,
        log,
        seen: Vec::new(),
    }
}

fn rig(answers: Vec<RootCheck>) -> Rig {
    rig_with(answers, None)
}

impl Rig {
    /// A tool result that names no space, and the wait until the task answered all it was asked for.
    async fn tool_result(&mut self) {
        self.watch.wake(Seen::ToolResult);
        self.watch.idle().await;
    }

    /// A copy of the work that failed with no space left on device, and the wait until the task answered.
    async fn failed_copy(&mut self) {
        self.watch.wake_after_failed_copy();
        self.watch.idle().await;
    }

    /// The `disk_low` notices recorded so far.
    fn disk_notices(&mut self) -> Vec<String> {
        self.seen.extend(self.rec.drain());
        self.seen
            .iter()
            .filter_map(|e| match &e.payload {
                Payload::Inline { value }
                    if e.event_type == EventType::TurnProgress
                        && value["kind"] == "notify"
                        && value["reason"] == "disk_low" =>
                {
                    value["detail"].as_str().map(str::to_string)
                }
                _ => None,
            })
            .collect()
    }

    /// Every event of the run that is no `disk_low` notice.
    fn other_events(&mut self) -> Vec<Value> {
        self.seen.extend(self.rec.drain());
        self.seen
            .iter()
            .filter_map(|e| match &e.payload {
                Payload::Inline { value } if value["reason"] != "disk_low" => Some(value.clone()),
                _ => None,
            })
            .collect()
    }

    fn root_lines(&self) -> Vec<String> {
        self.log
            .lines()
            .into_iter()
            .filter(|l| l.contains("the root volume"))
            .collect()
    }

    async fn stop(mut self) {
        if let Some(t) = self.task.take() {
            t.stop().await;
        }
    }
}

const REFUSED: &str = "The disk that holds the session's temp folder and the copies of the work refused a test write: no space left on device, 0 MiB free. Copies of the work can fail until it has room again. Nothing is deleted.";

#[tokio::test]
async fn i1129_a_tool_result_on_a_full_root_volume_says_so_although_the_session_storage_took_its_write()
 {
    let mut r = rig(vec![full()]);
    r.tool_result().await;
    assert_eq!(
        r.writes.tests.load(Ordering::SeqCst),
        1,
        "the session's storage got its own test write"
    );
    assert_eq!(r.probe.checks(), 1, "the root volume was looked at once");
    assert_eq!(r.disk_notices(), vec![REFUSED.to_string()]);
    let lines = r.log.lines();
    assert!(
        lines.iter().any(|l| l
            == "direct turn storage: a tool result named no space left on device; a test write to the session's storage worked"),
        "the line about the session's storage stays as it was: {lines:?}"
    );
    assert_eq!(
        r.root_lines(),
        vec![
            "direct turn storage: after a tool result that named no space left on device, a test write on the root volume, which holds the copies and the session's temp folder, was refused: no space left on device, 0 MiB free"
                .to_string()
        ]
    );
    r.stop().await;
}

#[tokio::test]
async fn i1129_a_failed_copy_that_named_no_space_has_the_root_volume_looked_at_with_no_write_to_the_session_storage()
 {
    let mut r = rig(vec![full()]);
    r.failed_copy().await;
    assert_eq!(r.probe.checks(), 1);
    assert_eq!(
        r.writes.tests.load(Ordering::SeqCst),
        0,
        "a failed copy tests the root volume only"
    );
    assert_eq!(r.disk_notices(), vec![REFUSED.to_string()]);
    assert_eq!(
        r.root_lines(),
        vec![
            "direct turn storage: after a copy of the work failed with no space left on device, a test write on the root volume, which holds the copies and the session's temp folder, was refused: no space left on device, 0 MiB free"
                .to_string()
        ]
    );
    r.stop().await;
}

#[tokio::test]
async fn i1129_a_refusal_of_the_root_volume_is_said_once_per_stretch() {
    let mut r = rig(vec![full(), full(), roomy(), full()]);
    r.tool_result().await;
    r.failed_copy().await;
    assert_eq!(
        r.disk_notices().len(),
        1,
        "a second refusal in the same stretch says nothing new"
    );
    r.tool_result().await;
    assert_eq!(
        r.disk_notices().len(),
        1,
        "a write the root volume took closes the stretch and says nothing"
    );
    r.tool_result().await;
    assert_eq!(
        r.disk_notices(),
        vec![REFUSED.to_string(), REFUSED.to_string()],
        "a refusal after the stretch closed is said again"
    );
    assert_eq!(r.probe.checks(), 4);
    r.stop().await;
}

#[tokio::test]
async fn i1129_a_root_volume_with_room_brings_one_plain_log_line_and_no_notice() {
    let mut r = rig(vec![roomy()]);
    r.tool_result().await;
    assert!(r.disk_notices().is_empty());
    assert_eq!(
        r.root_lines(),
        vec![
            "direct turn storage: after a tool result that named no space left on device, the root volume, which holds the copies and the session's temp folder, took a test write"
                .to_string()
        ],
        "no number in the line: the streams of a run hold it line for line"
    );
    r.stop().await;
}

#[tokio::test]
async fn i1129_a_probe_that_does_not_measure_the_root_volume_adds_no_line_and_no_event() {
    let mut r = rig(vec![RootCheck::default()]);
    r.tool_result().await;
    assert_eq!(r.probe.checks(), 1);
    assert!(r.disk_notices().is_empty());
    assert!(r.root_lines().is_empty(), "{:?}", r.log.lines());
    assert!(r.other_events().is_empty(), "{:?}", r.other_events());
    r.stop().await;
}

#[tokio::test]
async fn i1129_a_low_root_volume_is_said_once_per_crossing_and_the_prompt_loop_does_not_say_it_again()
 {
    let check = DiskCheck::new(Root::new(vec![]), Limits::default());
    let mut r = rig_with(vec![low(), low()], Some(check.root_latch()));
    r.tool_result().await;
    r.tool_result().await;
    let words = root_low_words(100, Limits::default().root_low_mb);
    assert_eq!(
        r.disk_notices(),
        vec![words.clone()],
        "said once while it stays low"
    );
    assert_eq!(
        r.root_lines(),
        vec![
            "direct turn storage: after a tool result that named no space left on device, the root volume, which holds the copies and the session's temp folder, took a test write; 100 MiB free, below the 512 MiB mark"
                .to_string();
            2
        ]
    );
    // The prompt loop's warning shares the latch: a reading at the next prompt boundary that is still low says nothing again.
    let mut boundary = DiskWatch::default();
    let still_low = Reading {
        root_free_mb: Some(90),
        ..Reading::default()
    };
    assert!(check.crossings(&mut boundary, &still_low).is_empty());
    // Room again, then low again: the crossing is said again, once, by whoever sees it first.
    let room = Reading {
        root_free_mb: Some(4000),
        ..Reading::default()
    };
    assert!(check.crossings(&mut boundary, &room).is_empty());
    assert_eq!(
        check.crossings(&mut boundary, &still_low),
        vec![root_low_words(90, 512)]
    );
    r.stop().await;
}

#[tokio::test]
async fn i1129_the_prompt_loop_warning_said_first_keeps_the_watch_quiet() {
    let check = DiskCheck::new(Root::new(vec![]), Limits::default());
    let mut boundary = DiskWatch::default();
    let still_low = Reading {
        root_free_mb: Some(90),
        ..Reading::default()
    };
    assert_eq!(check.crossings(&mut boundary, &still_low).len(), 1);
    let mut r = rig_with(vec![low()], Some(check.root_latch()));
    r.tool_result().await;
    assert!(
        r.disk_notices().is_empty(),
        "the crossing was said by the prompt loop"
    );
    r.stop().await;
}

#[tokio::test]
async fn i1129_the_host_probe_reads_the_root_volume_and_writes_in_the_run_folder_there() {
    let root = common::scratch("i1129-root");
    let agent_data = root.join(RUN).join("direct");
    std::fs::create_dir_all(&agent_data).unwrap();
    for d in [&root, &root.join(RUN), &agent_data] {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let workspace = common::scratch("i1129-workspace");
    let probe =
        HostDisk::new(&root, &workspace).with_write_dirs([agent_data.clone(), workspace.join(RUN)]);
    let check = probe.root_check().await;
    assert!(check.free_mb.is_some(), "{check:?}");
    assert_eq!(check.writable, Some(true), "{check:?}");
    assert_eq!(check.errno, None);
    let left: Vec<_> = std::fs::read_dir(&agent_data).unwrap().collect();
    assert!(left.is_empty(), "the test file is removed: {left:?}");
}

#[test]
fn i1129_the_reason_of_a_failed_copy_is_read_from_its_error() {
    use agentd::direct::copy_failure_reason;
    use harness_protocol::direct::DirectCopyFailure as F;
    let pilot = format!(
        "snapshot: git: git add: fatal: Unable to create '/var/lib/agentd/{RUN}/direct/snapshot.git/index.lock': No space left on device"
    );
    assert_eq!(copy_failure_reason(&pilot), F::NoSpace);
    assert_eq!(
        copy_failure_reason("write: No space left on device (os error 28)"),
        F::NoSpace
    );
    assert_eq!(
        copy_failure_reason("open: Read-only file system (os error 30)"),
        F::ReadOnly
    );
    assert_eq!(
        copy_failure_reason("not confirmed within 120 s"),
        F::TimeLimit
    );
    assert_eq!(
        copy_failure_reason("not stored within 30.5 s"),
        F::TimeLimit
    );
    assert_eq!(
        copy_failure_reason("put snapshot.bundle: service unavailable"),
        F::Other
    );
}

#[tokio::test]
async fn i1129_the_host_probe_judges_only_the_folders_of_the_root_volume() {
    use std::os::unix::fs::PermissionsExt as _;
    // The run's folders on the root volume may be written by others, so no test write goes there; the workspace's run folder is the
    // worker's own and would take one. The check judges nothing: it never writes on the session's storage.
    let root = common::scratch("i1129-root-other");
    let agent_data = root.join(RUN).join("direct");
    std::fs::create_dir_all(&agent_data).unwrap();
    for d in [&root, &root.join(RUN), &agent_data] {
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o777)).unwrap();
    }
    let workspace = common::scratch("i1129-workspace-own");
    let run_dir = workspace.join(RUN);
    std::fs::create_dir_all(&run_dir).unwrap();
    for d in [&workspace, &run_dir] {
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let probe =
        HostDisk::new(&root, &workspace).with_write_dirs([agent_data.clone(), run_dir.clone()]);
    let check = probe.root_check().await;
    assert!(check.free_mb.is_some(), "{check:?}");
    assert_eq!(
        check.writable, None,
        "no folder of the root volume was tried: {check:?}"
    );
}

// The fix round of issue 1129 (the check's change 1): the refused branch of the host probe's look, on a real disk. The run's folder on
// the root volume refuses a new file because it is the worker's own folder with no write bit; the branch reads no errno to decide, so
// this is the issue's own case on a real machine but for the words of the refusal.
#[tokio::test]
async fn i1129_a_tool_result_on_a_root_volume_folder_that_refuses_writes_is_said_on_a_real_disk() {
    use std::os::unix::fs::PermissionsExt as _;
    let mode =
        |d: &Path, m: u32| std::fs::set_permissions(d, std::fs::Permissions::from_mode(m)).unwrap();
    let root = common::scratch("i1129-real-root");
    let agent_data = root.join(RUN).join("direct");
    std::fs::create_dir_all(&agent_data).unwrap();
    mode(&root, 0o700);
    mode(&root.join(RUN), 0o700);
    mode(&agent_data, 0o500);
    assert!(
        std::fs::File::create(agent_data.join("try")).is_err(),
        "TRIGGER PRESENT: the folder refuses a new file for this user"
    );
    let workspace = common::scratch("i1129-real-workspace");
    let run_dir = workspace.join(RUN);
    std::fs::create_dir_all(&run_dir).unwrap();
    mode(&workspace, 0o700);
    mode(&run_dir, 0o700);
    let writes = Arc::new(Takes::default());
    let rec = EventRecorder::new(RUN, "direct");
    let log = MemoryLog::new();
    let watch = StorageWatch::new(WatchSetup {
        writes: writes.clone(),
        probe: Arc::new(
            HostDisk::new(&root, &workspace).with_write_dirs([agent_data.clone(), run_dir.clone()]),
        ),
        rec: rec.clone(),
        log: log.clone(),
        run_id: RUN.to_string(),
        session: 1,
        run_dir,
        limits: Limits::default(),
        test_refusal: false,
    });
    let task = watch.start();
    watch.wake(Seen::ToolResult);
    watch.idle().await;
    mode(&agent_data, 0o700);
    task.stop().await;
    let lines = log.lines();
    assert!(
        lines.iter().any(|l| l
            == "direct turn storage: a tool result named no space left on device; a test write to the session's storage worked"),
        "the session's storage took its write: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.starts_with(
            "direct turn storage: after a tool result that named no space left on device, a test write on the root volume, which holds the copies and the session's temp folder, was refused: "
        )),
        "the log says that the root volume refused the test write: {lines:?}"
    );
    let notices: Vec<String> = rec
        .drain()
        .into_iter()
        .filter_map(|e| match &e.payload {
            Payload::Inline { value }
                if e.event_type == EventType::TurnProgress
                    && value["kind"] == "notify"
                    && value["reason"] == "disk_low" =>
            {
                value["detail"].as_str().map(str::to_string)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        notices.len(),
        1,
        "one notice about the root volume: {notices:?}"
    );
    assert!(
        notices[0].starts_with(
            "The disk that holds the session's temp folder and the copies of the work refused a test write: "
        ),
        "{notices:?}"
    );
}

// The fix round of issue 1129: only a tool result has the root volume looked at; another wake makes its test write on the session's
// storage and no look at the root volume.
#[tokio::test]
async fn i1129_a_wake_that_is_no_tool_result_has_no_look_at_the_root_volume() {
    for seen in [Seen::PromptBoundary, Seen::EngineError] {
        let mut r = rig(vec![full()]);
        r.watch.wake(seen);
        r.watch.idle().await;
        assert_eq!(
            r.writes.tests.load(Ordering::SeqCst),
            1,
            "TRIGGER PRESENT: the wake of {seen:?} made its test write"
        );
        assert_eq!(
            r.probe.checks(),
            0,
            "{seen:?} has no look at the root volume"
        );
        assert!(r.root_lines().is_empty(), "{:?}", r.root_lines());
        assert!(r.disk_notices().is_empty());
        r.stop().await;
    }
}

// The fix round of issue 1129 (the check's silent skip): a look at the root volume asked while the read of a measurement of the disks is
// out is not dropped. How the read is held: the runtime has ONE thread for blocking work; the measurement reads its numbers there, and
// the test's own piece of blocking work, queued behind them, then holds the thread, so the measurement's test writes wait (the way of
// `b979_support`). The clock is stopped and moved by the test.
fn own_dir(label: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let d = common::scratch(label);
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
    d
}

/// The answer of `f` when it has one now; the clock does not move.
async fn now_or_never<T>(f: &mut (impl std::future::Future<Output = T> + Unpin)) -> Option<T> {
    std::future::poll_fn(|cx| match std::pin::Pin::new(&mut *f).poll(cx) {
        std::task::Poll::Ready(v) => std::task::Poll::Ready(Some(v)),
        std::task::Poll::Pending => std::task::Poll::Ready(None),
    })
    .await
}

fn held_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .max_blocking_threads(1)
        .build()
        .unwrap()
}

#[test]
fn i1129_a_root_look_asked_while_a_measurement_reads_waits_for_that_read_and_then_looks() {
    use agentd::direct::disk::MEASURE_LIMIT;
    let (root, ws) = (own_dir("i1129-wait-root"), own_dir("i1129-wait-ws"));
    let host = HostDisk::new(&root, &ws);
    let rt = held_runtime();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    rt.block_on(async {
        let mut m = host.measure();
        assert!(
            now_or_never(&mut m).await.is_none(),
            "TRIGGER PRESENT: the measurement's read is out"
        );
        let (runs, running) = std::sync::mpsc::channel::<()>();
        tokio::task::spawn_blocking(move || {
            let _ = runs.send(());
            let _ = wait.recv();
        });
        running.recv().unwrap();
        assert!(
            now_or_never(&mut m).await.is_none(),
            "TRIGGER PRESENT: the measurement's test writes wait for the held thread"
        );
        let mut look = host.root_check();
        assert_eq!(
            now_or_never(&mut look).await,
            None,
            "the look waits for the read that is out"
        );
        tokio::time::advance(MEASURE_LIMIT / 2).await;
        assert_eq!(
            now_or_never(&mut look).await,
            None,
            "halfway through the limit the look still waits"
        );
        release.send(()).unwrap();
        let reading = m.await;
        assert_eq!(reading.writable, Some(true), "{reading:?}");
        let check = look.await;
        assert!(check.free_mb.is_some(), "{check:?}");
        assert_eq!(
            check.writable,
            Some(true),
            "the look made its own test write: {check:?}"
        );
    });
}

// The fix round of issue 1129: a look that another read keeps waiting past the limit was not made, and its answer says so.
#[test]
fn i1129_a_root_look_that_a_read_keeps_waiting_past_the_limit_was_not_made() {
    use agentd::direct::disk::MEASURE_LIMIT;
    use std::time::Duration;
    let (root, ws) = (own_dir("i1129-busy-root"), own_dir("i1129-busy-ws"));
    let host = HostDisk::new(&root, &ws);
    let rt = held_runtime();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    rt.block_on(async {
        let mut m = host.measure();
        assert!(
            now_or_never(&mut m).await.is_none(),
            "TRIGGER PRESENT: the measurement's read is out"
        );
        let (runs, running) = std::sync::mpsc::channel::<()>();
        tokio::task::spawn_blocking(move || {
            let _ = runs.send(());
            let _ = wait.recv();
        });
        running.recv().unwrap();
        assert!(
            now_or_never(&mut m).await.is_none(),
            "TRIGGER PRESENT: the measurement's test writes wait for the held thread"
        );
        let mut look = host.root_check();
        assert_eq!(now_or_never(&mut look).await, None, "the look waits");
        tokio::time::advance(MEASURE_LIMIT - Duration::from_millis(1)).await;
        assert_eq!(
            now_or_never(&mut look).await,
            None,
            "the look waits up to its limit"
        );
        tokio::time::advance(Duration::from_millis(2)).await;
        let check = now_or_never(&mut look)
            .await
            .expect("the look ends at its limit");
        assert_eq!(
            check,
            RootCheck {
                unread: Some(RootUnread::Busy),
                ..RootCheck::default()
            },
            "the look was not made, and says why"
        );
    });
    let _ = release.send(());
    drop(rt);
}

fn unread(why: RootUnread) -> RootCheck {
    RootCheck {
        unread: Some(why),
        ..RootCheck::default()
    }
}

// The fix round of issue 1129: a look that ended at its limit with nothing measured writes one line of the log, and no notice.
#[tokio::test]
async fn i1129_a_look_at_the_root_volume_that_ended_at_its_limit_says_so_in_one_line() {
    let mut r = rig(vec![unread(RootUnread::Busy), unread(RootUnread::NoAnswer)]);
    r.tool_result().await;
    r.failed_copy().await;
    assert_eq!(r.probe.checks(), 2);
    assert_eq!(
        r.root_lines(),
        vec![
            "direct turn storage: after a tool result that named no space left on device, the root volume, which holds the copies and the session's temp folder, was not looked at: an earlier read of the disks did not end within 10 s".to_string(),
            "direct turn storage: after a copy of the work failed with no space left on device, the look at the root volume, which holds the copies and the session's temp folder, gave no answer within 10 s".to_string(),
        ]
    );
    assert!(r.disk_notices().is_empty(), "{:?}", r.disk_notices());
    r.stop().await;
}

/// A probe whose look at the root volume is held until the test lets it go.
#[derive(Debug, Default)]
struct HeldRoot {
    started: AtomicU32,
    go: tokio::sync::Notify,
}

impl DiskProbe for HeldRoot {
    fn measure(&self) -> BoxFuture<'_, Reading> {
        Box::pin(async { Reading::default() })
    }

    fn root_check(&self) -> BoxFuture<'_, RootCheck> {
        Box::pin(async move {
            self.started.fetch_add(1, Ordering::SeqCst);
            self.go.notified().await;
            roomy()
        })
    }
}

// The fix round of issue 1129, the bound of the background look (the rule for a background safety mechanism): nothing in front waits
// for a look at the root volume. While a look is held, the collector takes tool results that name no space left on device and the next
// tool calls, and the copy task asks for looks after failed copies: every call returns. The look's cost in time is measured by
// `b881_cost::i1129_cost_of_the_root_look_beside_tool_calls`; the numbers are in `crates/agentd/src/direct/AGENTS.md`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1129_nothing_in_front_waits_for_a_look_at_the_root_volume() {
    use agentd::acp::AcpHandler as _;
    use agentd::direct::collector::DirectCollector;
    let probe = Arc::new(HeldRoot::default());
    let rec = EventRecorder::new(RUN, "direct");
    let watch = StorageWatch::new(WatchSetup {
        writes: Arc::new(Takes::default()),
        probe: probe.clone(),
        rec: rec.clone(),
        log: MemoryLog::new(),
        run_id: RUN.to_string(),
        session: 1,
        run_dir: common::scratch("i1129-bound"),
        limits: Limits::default(),
        test_refusal: false,
    });
    let task = watch.start();
    let mut c = DirectCollector::new(rec.clone())
        .with_engine("cline")
        .with_storage_watch(watch.clone());
    let named = "cp: error writing 'out.bin': No space left on device";
    let call = |id: &str| {
        serde_json::json!({"sessionId": "s", "update": {"sessionUpdate": "tool_call", "toolCallId": id, "title": "run_commands: make",
               "kind": "execute", "status": "pending", "rawInput": {"commands": ["make"]}}})
    };
    let first = "first";
    c.on_notification("session/update", &call(first));
    c.on_notification(
        "session/update",
        &serde_json::json!({"sessionId": "s", "update": {"sessionUpdate": "tool_call_update", "toolCallId": first, "status": "failed",
                          "rawOutput": serde_json::json!([{"query": "make", "result": named, "success": false}]).to_string()}}),
    );
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while probe.started.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("TRIGGER PRESENT: the watch's look at the root volume started and is held");
    for i in 0..50 {
        let id = format!("r{i}");
        c.on_notification("session/update", &call(&id));
        c.on_notification(
            "session/update",
            &serde_json::json!({"sessionId": "s", "update": {"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "failed",
                              "rawOutput": serde_json::json!([{"query": "make", "result": named, "success": false}]).to_string()}}),
        );
        watch.wake_after_failed_copy();
    }
    c.on_notification("session/update", &call("next"));
    assert_eq!(
        probe.started.load(Ordering::SeqCst),
        1,
        "the look is still held: every call above returned beside it"
    );
    probe.go.notify_one();
    // The asks that came while the look was held are one more look, not fifty.
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while probe.started.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the asks that came while the look was held are one more look");
    probe.go.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(30), watch.idle())
        .await
        .expect("the watch answers once the looks are let go");
    assert_eq!(
        probe.started.load(Ordering::SeqCst),
        2,
        "one more look, not fifty"
    );
    task.stop().await;
}

// The fix round of issue 1129: a look whose own read gives no answer by the limit says so, and while that read is still out a second
// look waits for it and is not made. The only thread for blocking work is held by the test, so the look's own read waits for it.
// When that read ends at last, a look that waits for it is woken and makes its own test write.
#[test]
fn i1129_a_root_look_whose_own_read_gives_no_answer_by_the_limit_says_so() {
    use agentd::direct::disk::MEASURE_LIMIT;
    use std::time::Duration;
    let (root, ws) = (own_dir("i1129-slow-root"), own_dir("i1129-slow-ws"));
    let host = HostDisk::new(&root, &ws);
    let rt = held_runtime();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    rt.block_on(async {
        let (runs, running) = std::sync::mpsc::channel::<()>();
        tokio::task::spawn_blocking(move || {
            let _ = runs.send(());
            let _ = wait.recv();
        });
        running.recv().unwrap();
        let mut look = host.root_check();
        assert_eq!(
            now_or_never(&mut look).await,
            None,
            "the look's own read is out"
        );
        tokio::time::advance(MEASURE_LIMIT - Duration::from_millis(1)).await;
        assert_eq!(
            now_or_never(&mut look).await,
            None,
            "the look waits for its read up to its limit"
        );
        tokio::time::advance(Duration::from_millis(2)).await;
        let check = now_or_never(&mut look)
            .await
            .expect("the look ends at its limit");
        assert_eq!(check, unread(RootUnread::NoAnswer), "{check:?}");
        let mut next = host.root_check();
        assert_eq!(
            now_or_never(&mut next).await,
            None,
            "a second look waits for the read that is out"
        );
        tokio::time::advance(MEASURE_LIMIT + Duration::from_millis(1)).await;
        assert_eq!(
            now_or_never(&mut next).await,
            Some(unread(RootUnread::Busy)),
            "the second look was not made"
        );
        let mut third = host.root_check();
        assert_eq!(
            now_or_never(&mut third).await,
            None,
            "TRIGGER PRESENT: a third look waits while the given-up read is still out"
        );
        release.send(()).unwrap();
        let check = third.await;
        assert!(check.free_mb.is_some(), "{check:?}");
        assert_eq!(
            check.writable,
            Some(true),
            "the end of the given-up read wakes the waiting look, which makes its own test write: {check:?}"
        );
    });
    let _ = release.send(());
    drop(rt);
}

// The check of the fix round of issue 1129: the wait for a read that is out and the look's own read share the one limit, counted from
// the start of the look. The look waits half the limit for a measurement; its own read then waits behind a second held thread, and the
// look gives no answer when the limit counted from its start ends, not a whole limit after its read began.
#[test]
fn i1129_the_wait_and_the_look_s_own_read_share_one_limit_counted_from_the_look_s_start() {
    use agentd::direct::disk::MEASURE_LIMIT;
    use std::time::Duration;
    let (root, ws) = (own_dir("i1129-one-root"), own_dir("i1129-one-ws"));
    let host = HostDisk::new(&root, &ws);
    let rt = held_runtime();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let (release2, wait2) = std::sync::mpsc::channel::<()>();
    rt.block_on(async {
        let mut m = host.measure();
        assert!(
            now_or_never(&mut m).await.is_none(),
            "TRIGGER PRESENT: the measurement's read is out"
        );
        let (runs, running) = std::sync::mpsc::channel::<()>();
        tokio::task::spawn_blocking(move || {
            let _ = runs.send(());
            let _ = wait.recv();
        });
        running.recv().unwrap();
        assert!(
            now_or_never(&mut m).await.is_none(),
            "TRIGGER PRESENT: the measurement's test writes wait for the held thread"
        );
        let mut look = host.root_check();
        assert_eq!(
            now_or_never(&mut look).await,
            None,
            "the look waits for the read that is out"
        );
        tokio::time::advance(MEASURE_LIMIT / 2).await;
        assert_eq!(
            now_or_never(&mut look).await,
            None,
            "halfway through the limit the look still waits"
        );
        let (runs2, running2) = std::sync::mpsc::channel::<()>();
        tokio::task::spawn_blocking(move || {
            let _ = runs2.send(());
            let _ = wait2.recv();
        });
        release.send(()).unwrap();
        let reading = m.await;
        assert_eq!(reading.writable, Some(true), "{reading:?}");
        running2.recv().unwrap();
        assert_eq!(
            now_or_never(&mut look).await,
            None,
            "TRIGGER PRESENT: the look's own read waits behind the second held thread"
        );
        tokio::time::advance(MEASURE_LIMIT / 2 - Duration::from_millis(1)).await;
        assert_eq!(
            now_or_never(&mut look).await,
            None,
            "the look's own read waits up to the end of the one limit"
        );
        tokio::time::advance(Duration::from_millis(2)).await;
        let check = now_or_never(&mut look)
            .await
            .expect("the look ends when the one limit, counted from its start, ends");
        assert_eq!(check, unread(RootUnread::NoAnswer), "{check:?}");
    });
    let _ = release2.send(());
    drop(rt);
}
