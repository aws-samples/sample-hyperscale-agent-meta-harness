//! Issue 1412: the reap counts each process once.
//!
//! A live run ended its session with "reaped 128 process(es) ... (220 bash, 221 bash, 223 dd, 223 dd, 223 dd, 223 dd, 223 dd, 223 dd,
//! and 120 more), 1 remain": a `dd` that writes to a full disk takes time to exit after the kill, so every pass of the reap found it again
//! and added it again. The reap now records a process once, by its pid and start time: a later kill of the same process sends the signal
//! again and adds nothing, and a pid the kernel gave to a new process (another start time) is another process. The total of the line is
//! the number of processes that ended; a process still there when the bound passed is named once after "remain".
//!
//! The made-up `/proc` trees use pids above the kernel's largest pid limit (4,194,304), so the `kill` a reap sends for them
//! reaches no process of the machine. A process "exits" when a thread of the test removes its directory after the reap has opened its
//! `stat` a given number of times (an inotify watch counts the opens): every pass of the reap opens it twice, once to scan and once to
//! check the pid against its start time just before the kill.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::acp::Watched;
use agentd::direct::classify::{PromptDone, RawEnd, classify};
use agentd::direct::hooks::{
    DirectHook, DriverCtl, Event, PromptReplied, PromptSent, SessionStarted, TurnEnd, TurnVote,
};
use agentd::direct::messages::reap::{Reaper, TAG_ENV, reaped_line};
use agentd::direct::messages::{MemoryStore, MessagesHook, Settings, Wiring};
use agentd::logging::MemoryLog;
use harness_protocol::common::Usage;
use rustix::fs::inotify::{self, CreateFlags, Reader, WatchFlags};
use serde_json::json;
use std::mem::MaybeUninit;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// agentd in the made-up tree: no directory of its own, so it is never in a scan.
const SELF: u32 = 4_194_400;
const TAG: &str = "run-i1412";
/// The opens of `stat` in one pass of the reap: the scan, and the check of the start time before the kill.
const OPENS_PER_PASS: usize = 2;

/// Writes the three files of `/proc/<pid>` the scan reads, in the format of the kernel: a sleeping process left to process 1 that
/// carries the run's tag.
fn plant(root: &Path, pid: u32, comm: &str, start: u64) {
    let d = root.join(pid.to_string());
    std::fs::create_dir_all(&d).unwrap();
    write_stat(&d, pid, comm, start);
    std::fs::write(
        d.join("status"),
        format!("Name:\t{comm}\nState:\tS\nPid:\t{pid}\nPPid:\t1\nUid:\t1000\t1000\t1000\t1000\n"),
    )
    .unwrap();
    std::fs::write(d.join("environ"), format!("{TAG_ENV}={TAG}\0")).unwrap();
}

/// `/proc/<pid>/stat` with this name and start time, put in place at once (a rename), so a scan reads the old or the new text, never half.
fn write_stat(dir: &Path, pid: u32, comm: &str, start: u64) {
    let next = dir.join("stat.next");
    // pid (comm) state ppid pgrp session tty tpgid flags minflt cminflt majflt cmajflt utime stime cutime cstime prio nice threads itreal start ...
    std::fs::write(
        &next,
        format!(
            "{pid} ({comm}) S 1 1 1 0 -1 4194560 100 0 0 0 1 1 0 0 20 0 1 0 {start} 123456 100 18446744073709551615\n"
        ),
    )
    .unwrap();
    std::fs::rename(&next, dir.join("stat")).unwrap();
}

/// What happens to a made-up process once the reap has opened its `stat` a given number of times more.
enum Step {
    /// It exits: its directory goes.
    Exit,
    /// It exits and the kernel gives its pid to a new process, with this name and start time.
    Reused(&'static str, u64),
}

/// Plays `steps` on the process `pid` of `root` from a thread: each step waits until the reap has opened `<pid>/stat` the step's
/// number of times more, then happens. The watch is set before this returns, so no open of the reap is missed. The thread gives up
/// waiting after 30 s.
fn script(root: &Path, pid: u32, steps: Vec<(usize, Step)>) -> JoinHandle<()> {
    let dir = root.join(pid.to_string());
    let fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)
        .expect("an inotify instance for the count of opens");
    inotify::add_watch(&fd, &dir, WatchFlags::OPEN).expect("a watch on the made-up process");
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
        let mut seen = 0;
        let mut goal = 0;
        for (opens, step) in steps {
            goal += opens;
            while seen < goal && Instant::now() < deadline {
                let mut reader = Reader::new(&fd, &mut buf);
                loop {
                    match reader.next() {
                        Ok(event) => {
                            if event.file_name().is_some_and(|n| n.to_bytes() == b"stat") {
                                seen += 1;
                            }
                        }
                        Err(e) if e == rustix::io::Errno::AGAIN => break,
                        Err(e) => panic!("the count of opens: {e}"),
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            match step {
                Step::Exit => std::fs::remove_dir_all(&dir).unwrap(),
                Step::Reused(comm, start) => write_stat(&dir, pid, comm, start),
            }
        }
    })
}

fn reaper(root: PathBuf) -> Reaper {
    Reaper::with_root(root, SELF, TAG, None)
}

#[test]
fn i1412_a_process_that_survives_five_passes_and_then_exits_is_counted_once() {
    let root = common::scratch("i1412-slow");
    let pid = 4_194_411;
    plant(&root, pid, "slow-writer", 500);
    let exits = script(&root, pid, vec![(5 * OPENS_PER_PASS, Step::Exit)]);
    let report = reaper(root).reap_blocking(false, Duration::from_secs(10));
    exits.join().unwrap();
    assert!(
        report.rounds >= 5,
        "the process survived the first kill for five passes: {report:?}"
    );
    assert_eq!(report.killed, vec![pid], "{report:?}");
    assert_eq!(
        report.killed_names,
        vec![format!("{pid} slow-writer")],
        "{report:?}"
    );
    assert!(report.remaining.is_empty(), "{report:?}");
    assert_eq!(
        reaped_line(&report),
        format!("reaped 1 process(es) the engine left ({pid} slow-writer), 0 remain")
    );
}

#[test]
fn i1412_a_survivor_past_the_bound_is_named_once_after_remain_and_not_counted_as_reaped() {
    let root = common::scratch("i1412-survivor");
    let ends = 4_194_421;
    let stays = 4_194_422;
    plant(&root, ends, "slow-writer", 600);
    plant(&root, stays, "stuck-writer", 601);
    let exits = script(&root, ends, vec![(4 * OPENS_PER_PASS, Step::Exit)]);
    let report = reaper(root).reap_blocking(false, Duration::from_secs(3));
    exits.join().unwrap();
    assert!(report.rounds >= 5, "{report:?}");
    assert_eq!(report.remaining, vec![stays], "{report:?}");
    assert_eq!(
        report.killed,
        vec![ends, stays],
        "each process once, the survivor too; the line counts the survivor under remain only: {report:?}"
    );
    assert_eq!(
        report.killed_names,
        vec![
            format!("{ends} slow-writer"),
            format!("{stays} stuck-writer")
        ],
        "{report:?}"
    );
    assert_eq!(
        reaped_line(&report),
        format!(
            "reaped 1 process(es) the engine left ({ends} slow-writer), 1 remain ({stays} stuck-writer)"
        )
    );
}

#[test]
fn i1412_a_pid_reused_by_a_new_process_between_two_passes_counts_as_two() {
    let root = common::scratch("i1412-reused");
    let pid = 4_194_431;
    plant(&root, pid, "first-tool", 700);
    let plays = script(
        &root,
        pid,
        vec![
            (3 * OPENS_PER_PASS, Step::Reused("second-tool", 900)),
            (3 * OPENS_PER_PASS, Step::Exit),
        ],
    );
    let report = reaper(root).reap_blocking(false, Duration::from_secs(10));
    plays.join().unwrap();
    assert_eq!(
        report.killed,
        vec![pid, pid],
        "one pid, two processes: {report:?}"
    );
    assert_eq!(
        report.killed_names,
        vec![format!("{pid} first-tool"), format!("{pid} second-tool")],
        "{report:?}"
    );
    assert_eq!(
        reaped_line(&report),
        format!(
            "reaped 2 process(es) the engine left ({pid} first-tool, {pid} second-tool), 0 remain"
        )
    );
}

#[test]
fn i1412_a_family_that_ends_at_the_first_kill_reads_as_before() {
    // The healthy run of the issue: "reaped 2 process(es) the engine left (197 sleep, 198 sleep), 0 remain".
    let root = common::scratch("i1412-healthy");
    let (a, b) = (4_194_441, 4_194_442);
    plant(&root, a, "sleep", 800);
    plant(&root, b, "sleep", 801);
    let ends_a = script(&root, a, vec![(OPENS_PER_PASS, Step::Exit)]);
    let ends_b = script(&root, b, vec![(OPENS_PER_PASS, Step::Exit)]);
    let report = reaper(root).reap_blocking(false, Duration::from_secs(10));
    ends_a.join().unwrap();
    ends_b.join().unwrap();
    assert_eq!(report.killed, vec![a, b], "{report:?}");
    assert!(report.remaining.is_empty(), "{report:?}");
    assert_eq!(
        reaped_line(&report),
        format!("reaped 2 process(es) the engine left ({a} sleep, {b} sleep), 0 remain")
    );
}

#[tokio::test]
async fn i1412_the_line_of_a_hard_reset_counts_a_slow_process_once() {
    let root = common::scratch("i1412-reset");
    let pid = 4_194_451;
    plant(&root, pid, "slow-writer", 1_000);
    let (vote, lines) = hard_reset(&root, Settings::for_tests(), || {
        script(&root, pid, vec![(5 * OPENS_PER_PASS, Step::Exit)])
    })
    .await;
    assert!(!matches!(vote, TurnVote::Stop { .. }), "{vote:?} {lines:?}");
    assert_eq!(
        killed_lines(&lines),
        vec!["direct messages: engine and tools killed: 1 processes, 0 left"],
        "{lines:?}"
    );
}

#[tokio::test]
async fn i1412_the_line_of_a_hard_reset_counts_a_survivor_under_left_only() {
    let root = common::scratch("i1412-reset-stays");
    let pid = 4_194_471;
    plant(&root, pid, "stuck-writer", 1_200);
    let mut settings = Settings::for_tests();
    settings.quiesce = Duration::from_millis(300);
    let (vote, lines) = hard_reset(&root, settings, || std::thread::spawn(|| ())).await;
    assert!(matches!(vote, TurnVote::Stop { .. }), "{vote:?} {lines:?}");
    assert_eq!(
        killed_lines(&lines),
        vec!["direct messages: engine and tools killed: 0 processes, 1 left"],
        "the survivor got the kill and is counted as left only: {lines:?}"
    );
}

fn killed_lines(lines: &[String]) -> Vec<&String> {
    lines
        .iter()
        .filter(|l| l.contains("engine and tools killed"))
        .collect()
}

/// The module over the made-up `root` with a session open; then the tripwire (end_turn, usage 0, no update, an answer within moments)
/// makes it kill the engine and its tools at the turn end. `play` starts what happens to the processes once the session's own scan is
/// over. Returns the vote and the module's log.
async fn hard_reset(
    root: &Path,
    settings: Settings,
    play: impl FnOnce() -> JoinHandle<()>,
) -> (TurnVote, Vec<String>) {
    let hook = MessagesHook::new(MemoryStore::new(), settings);
    let log = MemoryLog::new();
    let (_cancel, rx) = watch::channel(false);
    hook.bind(
        Wiring::new(DriverCtl::new(), rx, log.clone()).with_reaper(reaper(root.to_path_buf())),
    );
    hook.on_event(&Event::SessionStarted(SessionStarted {
        session_id: "s1",
        number: 1,
        response: &json!({}),
        cwd: "/w",
        trigger: None,
    }));
    hook.flush().await;
    // The scan of the session start is over: from here every open of `stat` is the reap's.
    let played = play();
    hook.on_event(&Event::PromptSent(PromptSent {
        no: 1,
        session_id: "s1",
        text: "the task",
        origin: None,
    }));
    hook.on_event(&Event::PromptReplied(PromptReplied {
        no: 1,
        session_id: "s1",
        stop_reason: Some("end_turn"),
        usage: Some(Usage::default()),
        error: None,
    }));
    let raw = RawEnd {
        watched: Watched::Done(Ok(PromptDone {
            stop_reason: "end_turn".into(),
            usage: None,
        })),
        cancel_sent: false,
        message: "done".into(),
        setup_error: None,
    };
    let classified = classify(&raw);
    let vote = hook
        .on_turn_end(&TurnEnd {
            n: 1,
            session_id: Some("s1"),
            session: 1,
            raw: &raw,
            classified: &classified,
            files_changed: Some(1),
            interrupted: false,
            engine_working: false,
            time_left: Duration::from_secs(10_000),
            tool_calls: 1,
        })
        .await;
    played.join().unwrap();
    (vote, log.lines())
}

#[test]
fn i1412_a_reused_pid_whose_new_process_survives_counts_the_first_as_ended() {
    // The kernel gave the pid of an ended process to a new one, which is still there at the bound: the first process ended and is
    // reaped, the second remains. The two are told apart by their start time, not by the pid.
    let root = common::scratch("i1412-reused-stays");
    let pid = 4_194_461;
    plant(&root, pid, "first-tool", 1_100);
    let reuse = script(
        &root,
        pid,
        vec![(3 * OPENS_PER_PASS, Step::Reused("second-tool", 1_300))],
    );
    let report = reaper(root).reap_blocking(false, Duration::from_secs(1));
    reuse.join().unwrap();
    assert_eq!(report.killed, vec![pid, pid], "{report:?}");
    assert_eq!(report.remaining, vec![pid], "{report:?}");
    assert_eq!(
        reaped_line(&report),
        format!(
            "reaped 1 process(es) the engine left ({pid} first-tool), 1 remain ({pid} second-tool)"
        )
    );
}
