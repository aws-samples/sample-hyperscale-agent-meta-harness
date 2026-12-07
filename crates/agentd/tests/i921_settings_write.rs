//! Open points of the checked write of the git settings at the end of a session.
//!
//! * A try of the write that never answers: the end of the run is bounded by the bound of the repeat, the copy of the end is saved
//!   once a try has not answered within its answer limit, no second try starts while one is in flight, and the end names the storage that
//!   did not answer, never a repository that changed.
//! * Errno 28 at the calls before the five steps of the write (the removal of a leftover or a directory, the making of `.git/info`)
//!   is the storage's refusal and is repeated; another error there is not.
//! * EINTR at the close after a write and a sync that worked does not fail the write; any other answer of the close still does.
//! * A try started near the end of the bound still gets its answer limit.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::checked_write::{FileCalls, Host};
use agentd::direct::classify;
use agentd::direct::git_settings::{self, Repeat};
use agentd::logging::{LogSink, MemoryLog};
use agentd::workspace::{GitState, Worktree, prepare_local};
use common::{python_calc, scratch};
use harness_protocol::direct::DirectOutcome;
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const RUN: &str = "01RUNI921SETTINGSWRITE0001";

async fn checkout(label: &str) -> Worktree {
    let d = scratch(label);
    let src = python_calc(&d);
    prepare_local(&d.join("ws"), "run921", "direct", &src)
        .await
        .unwrap()
}

fn sink(log: &Arc<MemoryLog>) -> Arc<dyn LogSink> {
    log.clone()
}

/// A storage whose sync of the first `hang` files does not answer until the test opens the gate: the write of the git settings then
/// waits as long as the storage does. Every other call is the host's.
#[derive(Debug)]
struct Hanging {
    hang: AtomicU32,
    created: AtomicU32,
    gate: Mutex<bool>,
    opened: Condvar,
}

impl Hanging {
    fn first(hang: u32) -> Arc<Self> {
        Arc::new(Self {
            hang: AtomicU32::new(hang),
            created: AtomicU32::new(0),
            gate: Mutex::new(false),
            opened: Condvar::new(),
        })
    }

    fn open(&self) {
        *self.gate.lock().unwrap() = true;
        self.opened.notify_all();
    }

    fn created(&self) -> u32 {
        self.created.load(Ordering::SeqCst)
    }
}

impl FileCalls for Hanging {
    fn create(&self, path: &Path, mode: u32) -> std::io::Result<File> {
        self.created.fetch_add(1, Ordering::SeqCst);
        Host.create(path, mode)
    }

    fn sync(&self, file: &File) -> std::io::Result<()> {
        let hangs = self
            .hang
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok();
        if hangs {
            let mut open = self.gate.lock().unwrap();
            while !*open {
                open = self.opened.wait(open).unwrap();
            }
        }
        file.sync_all()
    }
}

/// A pause and an answer limit of a tenth of a second and a bound of one second, on the machine's own clock: a try that does not
/// answer holds a thread of its own, and the session's clock is not moved on while such a thread works.
const SHORT: Repeat = Repeat {
    every: Duration::from_millis(100),
    for_at_most: Duration::from_secs(1),
    answer_within: Duration::from_millis(100),
};

/// The first try never answers. The end of the run comes when the bound runs out, the copy of the end was saved once the answer limit passed
/// without an answer, no second try started beside the one in flight, and the label names the storage that did not answer.
#[tokio::test]
async fn i921_a_try_that_never_answers_ends_at_the_bound_with_its_own_words() {
    let wt = checkout("i921-hang").await;
    let state = GitState::snapshot(&wt).unwrap();
    let storage = Hanging::first(u32::MAX);
    let log = MemoryLog::new();
    let called = AtomicU32::new(0);
    let began = std::time::Instant::now();
    let called_after = Mutex::new(None);
    let put = tokio::time::timeout(
        Duration::from_secs(10),
        git_settings::put_back(
            &state,
            &wt,
            storage.clone(),
            SHORT,
            &sink(&log),
            None,
            async || {
                called.fetch_add(1, Ordering::SeqCst);
                *called_after.lock().unwrap() = Some(began.elapsed());
            },
        ),
    )
    .await;
    let waited = began.elapsed();
    // The try in flight is let go, so that the test's runtime can end.
    storage.open();
    let put = put.expect("the write of the git settings has a time limit");
    let why = put.expect_err("a write that never answered did not put the settings back");
    // The bound of the repeat, not much more: the end of the run does not wait for the storage.
    assert!(waited >= SHORT.for_at_most, "{waited:?}");
    assert!(waited < SHORT.for_at_most * 3, "{waited:?}");
    // The copy of the end was saved once, once the answer limit passed without an answer, before the wait went on.
    assert_eq!(called.load(Ordering::SeqCst), 1);
    let at = called_after.lock().unwrap().unwrap();
    assert!(
        at >= SHORT.answer_within && at < SHORT.for_at_most,
        "{at:?}"
    );
    // A write in flight is never raced by another.
    assert_eq!(storage.created(), 1);
    let c = classify::no_git(&why, RUN);
    assert_eq!(c.outcome, DirectOutcome::StoppedOther);
    let label = c.outcome.label_for(c.detail.as_deref());
    assert_eq!(
        label,
        "Cline stopped: the harness ended the run (the session's storage did not answer the write of the git settings for 1 s; agentd did not commit or bundle the checkout)"
    );
    let detail = c.detail.unwrap();
    assert!(
        detail.contains(&format!("ham pull {RUN} --snapshot downloads it")),
        "{detail}"
    );
    let lines = log.lines();
    assert!(
        lines.iter().any(|l| l
            == "direct turn git settings not put back: the session's storage did not answer the write of the git settings for 1 s; agentd runs no git in the checkout"),
        "{lines:?}"
    );
}

/// A try that answers late but within the bound puts the settings back: the copy of the end was saved while it was waited for, and
/// the run is not ended for it.
#[tokio::test]
async fn i921_a_try_that_answers_late_within_the_bound_puts_the_settings_back() {
    let wt = checkout("i921-late").await;
    let state = GitState::snapshot(&wt).unwrap();
    let storage = Hanging::first(1);
    let log = MemoryLog::new();
    let called = AtomicU32::new(0);
    let opener = storage.clone();
    let open_later = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        opener.open();
    });
    let put = tokio::time::timeout(
        Duration::from_secs(10),
        git_settings::put_back(
            &state,
            &wt,
            storage.clone(),
            SHORT,
            &sink(&log),
            None,
            async || {
                called.fetch_add(1, Ordering::SeqCst);
            },
        ),
    )
    .await;
    open_later.join().unwrap();
    let put = put.expect("the write of the git settings has a time limit");
    assert!(put.is_ok(), "{put:?}; the worker's log: {:?}", log.lines());
    // The copy of the end did not wait for the late answer.
    assert_eq!(called.load(Ordering::SeqCst), 1);
    let files = 1 + u32::from(wt.repo.join(".git/info/attributes").exists());
    assert_eq!(storage.created(), files, "one try of each file");
    state.verify(&wt).unwrap();
}

/// A storage that answers errno 28 to the first `times` calls of one of the calls a write of the git settings makes before its five
/// steps: the removal of a file (`remove`), of a directory (`remove_dir`) or the making of `.git/info` (`mkdir`).
#[derive(Debug)]
struct RefusesBefore {
    call: &'static str,
    left: AtomicU32,
}

impl RefusesBefore {
    fn at(call: &'static str, times: u32) -> Arc<Self> {
        Arc::new(Self {
            call,
            left: AtomicU32::new(times),
        })
    }

    fn answer(&self, call: &str) -> std::io::Result<()> {
        if call == self.call
            && self
                .left
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
        {
            return Err(std::io::Error::from_raw_os_error(28));
        }
        Ok(())
    }
}

impl FileCalls for RefusesBefore {
    fn remove_file(&self, path: &Path) -> std::io::Result<()> {
        self.answer("remove")?;
        std::fs::remove_file(path)
    }

    fn remove_dir_all(&self, path: &Path) -> std::io::Result<()> {
        self.answer("remove_dir")?;
        std::fs::remove_dir_all(path)
    }

    fn create_dir(&self, path: &Path) -> std::io::Result<()> {
        self.answer("mkdir")?;
        std::fs::create_dir(path)
    }
}

/// The pause and the bound on the session's stopped clock: the pauses pass at once.
const QUICK: Repeat = Repeat {
    every: Duration::from_millis(5),
    for_at_most: Duration::from_secs(2),
    answer_within: Duration::from_secs(5),
};

/// Errno 28 at the three calls before the five steps of the write is the storage's refusal too: the removal of a leftover beside
/// the file, the removal of a directory in the file's place, and the making of `.git/info`. Each is repeated like a refused write,
/// and the run does not end as a repository that is not trusted.
#[tokio::test]
async fn i921_errno_28_before_the_write_is_a_refusal_and_is_repeated() {
    for call in ["remove", "remove_dir", "mkdir"] {
        let wt = checkout("i921-before").await;
        let git = wt.repo.join(".git");
        std::fs::create_dir_all(git.join("info")).unwrap();
        std::fs::write(git.join("info/attributes"), b"*.txt text\n").unwrap();
        let state = GitState::snapshot(&wt).unwrap();
        // What the engine left that makes the write call `call` first.
        let file = match call {
            "remove" => {
                std::fs::write(git.join("config.agentd-new"), b"left over").unwrap();
                ".git/config"
            }
            "remove_dir" => {
                std::fs::remove_file(git.join("config")).unwrap();
                std::fs::create_dir(git.join("config")).unwrap();
                ".git/config"
            }
            _ => {
                std::fs::remove_dir_all(git.join("info")).unwrap();
                ".git/info/attributes"
            }
        };
        let storage = RefusesBefore::at(call, 1);
        let log = MemoryLog::new();
        tokio::time::pause();
        let put =
            git_settings::put_back(&state, &wt, storage, QUICK, &sink(&log), None, async || {})
                .await;
        tokio::time::resume();
        let lines = log.lines();
        assert!(put.is_ok(), "{call}: {put:?}; the worker's log: {lines:?}");
        state.verify(&wt).unwrap();
        let step = if call == "mkdir" { "mkdir" } else { "remove" };
        assert_eq!(
            lines[0],
            format!(
                "direct turn git settings: the session's storage refused the write of {file} ({step}: No space left on device (os error 28)); the write is repeated every 0 s for up to 2 s"
            ),
            "{call}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("not trusted")),
            "{call}: {lines:?}"
        );
    }
}

/// Only errno 28 there is a refusal: another error at the removal of a leftover is not repeated and keeps its words.
#[tokio::test]
async fn i921_another_error_before_the_write_is_not_repeated() {
    #[derive(Debug)]
    struct Eio;
    impl FileCalls for Eio {
        fn remove_file(&self, _path: &Path) -> std::io::Result<()> {
            Err(std::io::Error::from_raw_os_error(5))
        }
    }
    let wt = checkout("i921-before-eio").await;
    let git = wt.repo.join(".git");
    let state = GitState::snapshot(&wt).unwrap();
    std::fs::write(git.join("config.agentd-new"), b"left over").unwrap();
    let log = MemoryLog::new();
    let put = git_settings::put_back(
        &state,
        &wt,
        Arc::new(Eio),
        QUICK,
        &sink(&log),
        None,
        async || {},
    )
    .await;
    let Err(git_settings::NotPutBack::Other(e)) = &put else {
        panic!("{put:?}")
    };
    assert!(e.to_string().ends_with("(os error 5)"), "{e}");
    assert_eq!(log.lines().len(), 1, "{:?}", log.lines());
    assert!(log.lines()[0].starts_with("direct turn repository not trusted: workspace I/O: "));
}

/// A storage whose close answers `errno` and whose sync answers `sync_errno` when it is set; every other call is the host's.
#[derive(Debug)]
struct CloseSays {
    errno: i32,
    sync_errno: Option<i32>,
}

impl FileCalls for CloseSays {
    fn sync(&self, file: &File) -> std::io::Result<()> {
        if let Some(errno) = self.sync_errno {
            return Err(std::io::Error::from_raw_os_error(errno));
        }
        file.sync_all()
    }

    fn close(&self, file: File) -> std::io::Result<()> {
        drop(file);
        Err(std::io::Error::from_raw_os_error(self.errno))
    }
}

/// EINTR at the close after a write and a sync that worked: Linux closed the descriptor and the synced data is on the storage, so
/// the write is done and the file is renamed into place (the comparison then reads it back). The close is still read: EINTR after a
/// sync that failed, and EIO after a sync that worked, are what they were.
#[tokio::test]
async fn i921_eintr_at_the_close_after_a_sync_that_worked_ends_the_write() {
    use agentd::checked_write;
    let d = scratch("i921-close");
    let (target, beside) = (d.join("file"), d.join("file.new"));
    std::fs::write(&target, "earlier").unwrap();
    let eintr = CloseSays {
        errno: 4,
        sync_errno: None,
    };
    checked_write::replace(&eintr, &beside, &target, 0o644, b"new").unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
    assert!(std::fs::symlink_metadata(&beside).is_err());
    // EINTR after a sync that failed: the sync is the answer.
    let failed = checked_write::replace(
        &CloseSays {
            errno: 4,
            sync_errno: Some(5),
        },
        &beside,
        &target,
        0o644,
        b"newer",
    )
    .unwrap_err();
    assert_eq!((failed.0, failed.1.raw_os_error()), ("sync", Some(5)));
    // EIO at the close after a sync that worked is still an error of the close.
    let failed = checked_write::replace(
        &CloseSays {
            errno: 5,
            sync_errno: None,
        },
        &beside,
        &target,
        0o644,
        b"newer",
    )
    .unwrap_err();
    assert_eq!((failed.0, failed.1.raw_os_error()), ("close", Some(5)));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");

    // The end of a run: the git settings are put back, and the run is not ended for it.
    let wt = checkout("i921-close-run").await;
    let state = GitState::snapshot(&wt).unwrap();
    let log = MemoryLog::new();
    let put = git_settings::put_back(
        &state,
        &wt,
        Arc::new(CloseSays {
            errno: 4,
            sync_errno: None,
        }),
        QUICK,
        &sink(&log),
        None,
        async || {},
    )
    .await;
    assert!(put.is_ok(), "{put:?}; the worker's log: {:?}", log.lines());
    assert!(log.lines().is_empty(), "{:?}", log.lines());
    state.verify(&wt).unwrap();
}

/// A storage that refuses every write at its sync, and whose sync of the try that starts last before the bound does not answer for
/// `late`. Every try started near the end of the bound still gets its answer limit: it is not given up the moment the bound runs out.
#[derive(Debug)]
struct RefusesThenSlow {
    slow_from: u32,
    late: Duration,
    created: AtomicU32,
}

impl FileCalls for RefusesThenSlow {
    fn create(&self, path: &Path, mode: u32) -> std::io::Result<File> {
        self.created.fetch_add(1, Ordering::SeqCst);
        Host.create(path, mode)
    }

    fn sync(&self, _file: &File) -> std::io::Result<()> {
        if self.created.load(Ordering::SeqCst) > self.slow_from {
            std::thread::sleep(self.late);
            return Ok(());
        }
        Err(std::io::Error::from_raw_os_error(28))
    }
}

/// The last try before the bound starts close to it and answers within its answer limit: the settings are put back. A try is given
/// at least `answer_within` from its own start, so a try made at the end of the bound is not cut off at the bound itself.
#[tokio::test]
async fn i921_a_try_started_near_the_bound_still_gets_its_answer_limit() {
    let wt = checkout("i921-near-bound").await;
    let state = GitState::snapshot(&wt).unwrap();
    // Tries at 0, 100, ..., 1000 ms are refused; the try at the bound (the 11th) answers after 300 ms, inside its answer limit of
    // 500 ms and after the bound.
    let storage = Arc::new(RefusesThenSlow {
        slow_from: 10,
        late: Duration::from_millis(300),
        created: AtomicU32::new(0),
    });
    let repeat = Repeat {
        every: Duration::from_millis(100),
        for_at_most: Duration::from_secs(1),
        answer_within: Duration::from_millis(500),
    };
    let log = MemoryLog::new();
    let put = git_settings::put_back(
        &state,
        &wt,
        storage.clone(),
        repeat,
        &sink(&log),
        None,
        async || {},
    )
    .await;
    assert!(put.is_ok(), "{put:?}; the worker's log: {:?}", log.lines());
    state.verify(&wt).unwrap();
}
