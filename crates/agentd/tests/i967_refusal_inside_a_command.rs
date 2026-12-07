//! A storage refusal that begins and ends inside one long command.
//!
//! A command of a workload failed after 208 s with "OSError: [Errno 28] No space left on device" and left one file empty. When its
//! result reached the worker the storage took writes again: the worker's own test write worked, the watch logged one line and the
//! run said nothing. These tests hold that a failed call whose final result names no space left on device, followed by a test write
//! the storage took, brings one notice with the reason `no_space_named`, once in a session; that a call which only printed the words
//! and ended well still brings none (the live row's leg `quote`); and that a refused test write still brings the storage notice and
//! not this one.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::BoxFuture;
use agentd::acp::AcpHandler;
use agentd::direct::collector::DirectCollector;
use agentd::direct::disk::{DiskProbe, Limits, Reading};
use agentd::direct::storage_watch::{StorageWatch, StorageWrites, WatchSetup, WriteError};
use agentd::events::EventRecorder;
use agentd::logging::MemoryLog;
use harness_protocol::envelope::{Envelope, EventType, Payload};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

const RUN: &str = "01M88EMAFQ41X2S6X4YFVRNTG2";

/// The output of the measured command, shortened: a traceback that ends in errno 28, and the engine's exit line.
const FAILED: &str = "Traceback (most recent call last):\n  File \"longjob.py\", line 41, in <module>\n    with open(path, \"w\") as f:\nOSError: [Errno 28] No space left on device\n[Command exited with code 1]";
/// The output of a command that only prints the words and ends well.
const PRINTED: &str = "No space left on device\n[Command exited with code 0]";
/// The sentence of the notice.
const SENTENCE: &str = "A command failed with no space left on device, and ham's own test write right after it worked. A file the command wrote can be empty.";

/// Test writes that answer from a list of errnos (then: taken).
#[derive(Debug, Default)]
struct Writes {
    answers: Mutex<VecDeque<i32>>,
    tests: AtomicU32,
}

impl StorageWrites for Writes {
    fn test(&self, _run_dir: &Path) -> Result<(), WriteError> {
        self.tests.fetch_add(1, Ordering::SeqCst);
        match self.answers.lock().unwrap().pop_front() {
            None => Ok(()),
            Some(errno) => Err(WriteError {
                step: "write",
                errno: Some(errno),
                text: std::io::Error::from_raw_os_error(errno).to_string(),
                test_switch: false,
            }),
        }
    }

    fn marker(&self, _run_dir: &Path, _bytes: &[u8]) -> Result<(), WriteError> {
        Ok(())
    }
}

#[derive(Debug)]
struct Size;

impl DiskProbe for Size {
    fn measure(&self) -> BoxFuture<'_, Reading> {
        Box::pin(async { Reading::default() })
    }

    fn storage_used(&self) -> BoxFuture<'_, (Option<u64>, bool)> {
        Box::pin(async { (Some(165), false) })
    }
}

struct Rig {
    watch: StorageWatch,
    collector: DirectCollector,
    writes: Arc<Writes>,
    rec: Arc<EventRecorder>,
    log: Arc<MemoryLog>,
    seen: Vec<Envelope>,
    calls: u32,
}

fn rig(refusals: Vec<i32>) -> Rig {
    let writes = Arc::new(Writes {
        answers: Mutex::new(refusals.into()),
        tests: AtomicU32::new(0),
    });
    let rec = EventRecorder::new(RUN, "direct");
    let log = MemoryLog::new();
    let watch = StorageWatch::new(WatchSetup {
        writes: writes.clone(),
        probe: Arc::new(Size),
        rec: rec.clone(),
        log: log.clone(),
        run_id: RUN.to_string(),
        session: 1,
        run_dir: common::scratch("i967-watch"),
        limits: Limits::default(),
        test_refusal: false,
    });
    let collector = DirectCollector::new(rec.clone())
        .with_engine("cline")
        .with_storage_watch(watch.clone());
    Rig {
        watch,
        collector,
        writes,
        rec,
        log,
        seen: Vec::new(),
        calls: 0,
    }
}

impl Rig {
    /// One shell call that ends with `status` and `output`, and the wait until the watch has answered it.
    async fn call(&mut self, status: &str, output: &str) {
        self.calls += 1;
        let id = format!("t{}", self.calls);
        let cmd = "python3 longjob.py --dir work --iters 10500";
        let start = json!({"sessionId": "s1", "update": {"sessionUpdate": "tool_call", "toolCallId": id,
            "title": format!("run_commands: {cmd}"), "kind": "execute", "status": "pending",
            "rawInput": {"commands": [cmd]}}});
        let result =
            json!([{"query": cmd, "result": output, "success": status == "completed"}]).to_string();
        let end = json!({"sessionId": "s1", "update": {"sessionUpdate": "tool_call_update", "toolCallId": id,
            "status": status, "rawOutput": Value::String(result)}});
        self.collector.on_notification("session/update", &start);
        self.collector.on_notification("session/update", &end);
        self.watch.idle().await;
    }

    /// The `notify` events with `reason` recorded so far.
    fn notices(&mut self, reason: &str) -> Vec<Value> {
        self.seen.extend(self.rec.drain());
        self.seen
            .iter()
            .filter_map(|e| match &e.payload {
                Payload::Inline { value }
                    if e.event_type == EventType::TurnProgress
                        && value["kind"] == "notify"
                        && value["reason"] == reason =>
                {
                    Some(value.clone())
                }
                _ => None,
            })
            .collect()
    }
}

#[tokio::test]
async fn i967_a_failed_command_that_named_no_space_brings_a_notice_when_the_test_write_worked() {
    let mut r = rig(Vec::new());
    let task = r.watch.start();
    r.call("completed", FAILED).await;
    assert_eq!(r.writes.tests.load(Ordering::SeqCst), 1);
    assert!(
        r.notices("storage_refused").is_empty(),
        "the storage took the worker's write"
    );
    let named = r.notices("no_space_named");
    assert_eq!(
        named.len(),
        1,
        "I967 SYMPTOM: a failed command named no space left on device, the worker's test write worked and the run said nothing; log: {:?}",
        r.log.lines()
    );
    assert_eq!(named[0]["detail"], SENTENCE);
    assert!(SENTENCE.chars().count() <= 160, "one notice line");
    assert!(
        r.log.lines().iter().any(|l| l
            == "direct turn storage: a tool result named no space left on device; a test write to the session's storage worked"),
        "the line the live row stands on is kept: {:?}",
        r.log.lines()
    );
    // Once in a session: a second failed command with the words adds no notice.
    r.call("failed", FAILED).await;
    assert_eq!(r.writes.tests.load(Ordering::SeqCst), 2);
    assert_eq!(r.notices("no_space_named").len(), 1, "{:?}", r.log.lines());
    task.stop().await;
}

#[tokio::test]
async fn i967_a_command_that_only_printed_the_words_and_ended_well_brings_no_notice() {
    let mut r = rig(Vec::new());
    let task = r.watch.start();
    r.call("completed", PRINTED).await;
    assert_eq!(
        r.writes.tests.load(Ordering::SeqCst),
        1,
        "the storage is still tested"
    );
    assert!(r.notices("no_space_named").is_empty());
    assert!(r.notices("storage_refused").is_empty());
    task.stop().await;
}

#[tokio::test]
async fn i967_a_refused_test_write_brings_the_storage_notice_and_not_this_one() {
    let mut r = rig(vec![28]);
    let task = r.watch.start();
    r.call("completed", FAILED).await;
    assert_eq!(r.notices("storage_refused").len(), 1, "{:?}", r.log.lines());
    assert!(r.notices("no_space_named").is_empty());
    task.stop().await;
}
