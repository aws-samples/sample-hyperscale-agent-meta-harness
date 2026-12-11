//! The switch of the live test row and its limits.
//!
//! A real refusal of the session's storage cannot be made on demand, so one switch makes the worker answer one test write with
//! errno 28. Its limits: only a worker built for an account entry with the role `active` or `test` reads it, from its own
//! environment, which only the stage's deploy sets, and the deploy sets it for a test stage alone (`b909_switch_role.rs`); in a
//! build for the role `history` or for an unknown role the same variable does nothing; no request member, no user setting and no
//! file of a work tree reaches it; it answers one test write and never again in that session; the log and the notice event say
//! that the switch made the answer. The last two are held by `b881_storage_watch.rs` and `b881_whole_run.rs`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::config::{
    DirectConfig, STORAGE_TEST_REFUSAL_VAR, built_for_role, storage_test_refusal,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn var(value: Option<&'static str>) -> impl Fn(&str) -> Option<String> {
    move |k: &str| {
        (k == STORAGE_TEST_REFUSAL_VAR)
            .then(|| value.map(str::to_string))
            .flatten()
    }
}

#[test]
fn b881_a_worker_built_for_a_test_entry_reads_the_switch_only_with_the_value_1() {
    assert_eq!(STORAGE_TEST_REFUSAL_VAR, "AGENTD_TEST_STORAGE_REFUSAL");
    assert!(storage_test_refusal(&var(Some("1")), "test"));
    assert!(storage_test_refusal(&var(Some(" 1 ")), "test"));
    // Only the value 1 switches it on.
    for off in [
        None,
        Some(""),
        Some("0"),
        Some("true"),
        Some("yes"),
        Some("on"),
        Some("2"),
    ] {
        assert!(!storage_test_refusal(&var(off), "test"), "{off:?}");
    }
}

#[test]
fn b881_in_a_build_for_a_history_or_unknown_entry_the_same_variable_does_nothing() {
    for role in ["history", "", "Test", "official"] {
        assert!(!storage_test_refusal(&var(Some("1")), role), "{role:?}");
    }
    // The binary of this test run carries its own selection: the config follows it and nothing else.
    let role = built_for_role();
    assert!(["active", "history", "test"].contains(&role), "{role:?}");
    let on = DirectConfig::from_vars(&var(Some("1")));
    assert_eq!(on.storage_test_refusal, role == "active" || role == "test");
    // Without the variable it is off in every build.
    assert!(!DirectConfig::from_vars(&var(None)).storage_test_refusal);
    assert!(!DirectConfig::default().storage_test_refusal);
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n != "target") {
                rust_files(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn b881_no_request_member_user_setting_or_file_of_the_work_tree_reaches_the_switch() {
    let root = common::repo_root();
    let mut files = Vec::new();
    for krate in std::fs::read_dir(root.join("crates")).unwrap() {
        let src = krate.unwrap().path().join("src");
        if src.is_dir() {
            rust_files(&src, &mut files);
        }
    }
    assert!(
        files.len() > 200,
        "the product's sources were not found: {}",
        files.len()
    );
    let rel = |p: &Path| p.strip_prefix(&root).unwrap().to_string_lossy().to_string();
    // The variable is named in one source file: the worker's own config, which reads the worker's process environment.
    let named: Vec<String> = files
        .iter()
        .filter(|p| {
            std::fs::read_to_string(p)
                .unwrap()
                .contains("TEST_STORAGE_REFUSAL")
        })
        .map(|p| rel(p))
        .collect();
    assert_eq!(named, vec!["crates/agentd/src/config.rs".to_string()]);
    // The config's member is read in one place: where the watch of a session is built.
    let mut read: Vec<String> = files
        .iter()
        .filter(|p| {
            std::fs::read_to_string(p)
                .unwrap()
                .contains("storage_test_refusal")
        })
        .map(|p| rel(p))
        .collect();
    read.sort();
    assert_eq!(
        read,
        vec![
            "crates/agentd/src/config.rs".to_string(),
            "crates/agentd/src/direct/mod.rs".to_string()
        ]
    );
    // No wire type, no client setting and no schema knows a word for it: a request or a setting cannot carry it.
    for dir in [
        "crates/harness-protocol/src",
        "crates/ham-core/src",
        "crates/ham/src",
        "crates/control-api/src",
        "crates/run-session/src",
        "crates/worker-api/src",
    ] {
        let mut inner = Vec::new();
        rust_files(&root.join(dir), &mut inner);
        for p in inner {
            let text = std::fs::read_to_string(&p).unwrap().to_lowercase();
            for word in [
                "storagetestrefusal",
                "teststoragerefusal",
                "test_storage_refusal",
                "storage_test_refusal",
            ] {
                assert!(!text.contains(word), "{word} in {}", rel(&p));
            }
        }
    }
    for e in std::fs::read_dir(root.join("schemas")).unwrap() {
        let p = e.unwrap().path();
        if p.is_file() {
            let text = std::fs::read_to_string(&p)
                .unwrap_or_default()
                .to_lowercase();
            assert!(
                !text.contains("storagerefusal")
                    && !text.contains("storage_refusal")
                    && !text.contains("testrefusal"),
                "{}",
                rel(&p)
            );
        }
    }
    // The engine's environment is built from a fixed list and the run's own values (`engine::launch`); the worker's own environment is
    // not handed on, so the variable is not something an engine or a command of a run can read back or set for the worker.
    let launch = std::fs::read_to_string(root.join("crates/agentd/src/engine/launch.rs")).unwrap();
    assert!(
        !launch.contains("std::env::vars()"),
        "the engine's environment copies the worker's"
    );
}

/// Writes that count the test writes and take every write.
#[derive(Debug, Default)]
struct Counted {
    tests: std::sync::atomic::AtomicU32,
}

impl agentd::direct::storage_watch::StorageWrites for Counted {
    fn test(&self, _run_dir: &Path) -> Result<(), agentd::direct::storage_watch::WriteError> {
        self.tests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    fn marker(
        &self,
        _run_dir: &Path,
        _bytes: &[u8],
    ) -> Result<(), agentd::direct::storage_watch::WriteError> {
        Ok(())
    }
}

/// A size of 12 MiB for the notice.
#[derive(Debug)]
struct Twelve;

impl agentd::direct::disk::DiskProbe for Twelve {
    fn measure(&self) -> agentd::BoxFuture<'_, agentd::direct::disk::Reading> {
        Box::pin(async { agentd::direct::disk::Reading::default() })
    }

    fn storage_used(&self) -> agentd::BoxFuture<'_, (Option<u64>, bool)> {
        Box::pin(async { (Some(12), false) })
    }
}

/// A tool result that names the words while the test write of a prompt boundary has not started is answered by that write.
/// The switch of the live test row answers such a write as it answers a write the tool result asked for itself, once a copy of the
/// session was marked: the live row then gets its notice whichever of the two writes answered the tool result.
#[tokio::test]
async fn i930_the_switch_answers_a_test_write_that_a_tool_result_found_pending() {
    use agentd::direct::storage_watch::{CopyRef, Seen, StorageWatch, WatchSetup};
    use harness_protocol::envelope::{EventType, Payload};
    let writes = Arc::new(Counted::default());
    let rec = agentd::events::EventRecorder::new("01JRUN0000000000000000000A", "direct");
    let log = agentd::logging::MemoryLog::new();
    let watch = StorageWatch::new(WatchSetup {
        writes: writes.clone(),
        probe: Arc::new(Twelve),
        rec: rec.clone(),
        log: log.clone(),
        run_id: "01JRUN0000000000000000000A".to_string(),
        session: 1,
        run_dir: common::scratch("i930-switch"),
        limits: agentd::direct::disk::Limits::default(),
        test_refusal: true,
    });
    let task = watch.start();
    watch
        .marker_write(
            b"{}".to_vec(),
            Some(CopyRef {
                session: 1,
                count: 1,
                at: "2026-11-21T00:31:12Z".to_string(),
                head_sha: format!("{:040x}", 1),
                version_id: "version-of-copy-1".to_string(),
            }),
        )
        .await
        .unwrap();
    // Both wakes arrive before the task runs: one test write, which the prompt boundary asked for and the tool result found pending.
    watch.wake(Seen::PromptBoundary);
    watch.wake(Seen::ToolResult);
    watch.idle().await;
    let notices: Vec<serde_json::Value> = rec
        .drain()
        .into_iter()
        .filter_map(|e| match e.payload {
            Payload::Inline { value }
                if e.event_type == EventType::TurnProgress
                    && value["reason"] == "storage_refused" =>
            {
                Some(value)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        notices.len(),
        1,
        "the switch did not answer the test write that a tool result found pending; log: {:?}",
        log.lines()
    );
    assert_eq!(notices[0]["storage"]["testSwitch"], true);
    assert_eq!(notices[0]["storage"]["seen"], "prompt");
    assert_eq!(
        writes.tests.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the switch touched the storage"
    );
    // A prompt boundary alone is still the real write, and the switch never answers again.
    watch.wake(Seen::PromptBoundary);
    watch.idle().await;
    watch.wake(Seen::ToolResult);
    watch.idle().await;
    assert_eq!(writes.tests.load(std::sync::atomic::Ordering::SeqCst), 2);
    task.stop().await;
}
